use super::*;
use crate::AgentHandle;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, wait_until,
};
use flowy_agent_core::{QuestionResultRecord, SessionIndex};
use serde_json::json;
use std::sync::atomic::AtomicUsize;

const TIMEOUT: Duration = Duration::from_secs(25);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Forbidden,
    During,
    After,
    RetrySummary,
    Revise,
    RetryWorker,
    RetryStored,
}

fn server(case: Case, barrier: Arc<PromptGate>) -> RouterMockServer {
    let reports = AtomicUsize::new(0);
    let floors = AtomicUsize::new(0);
    RouterMockServer::start(
        barrier,
        Arc::new(move |req, gate| {
            let prompt = req.last_user.as_str();
            if prompt.starts_with("[WorkEventBatch]") {
                let n = reports.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    gate.enter_and_wait("first");
                    if case == Case::Forbidden {
                        return MockReply::ToolCalls(vec![(
                            "not-authorized".into(),
                            "dispatch_work".into(),
                            json!({"request_id":"third", "brief":"unexpected third","mode":"read_only"}),
                        )]);
                    }
                    if case == Case::RetrySummary {
                        return MockReply::HttpStatus(
                            503,
                            "temporary outage".into(),
                        );
                    }
                    if matches!(case, Case::RetryWorker | Case::RetryStored) {
                        return MockReply::Text("OLD_FLOOR_FAILED".into());
                    }
                } else if matches!(
                    case,
                    Case::Revise | Case::RetryWorker | Case::RetryStored
                ) {
                    gate.enter_and_wait("second");
                    return MockReply::Text("UPDATED_REPORT".into());
                }
                return MockReply::Text("OLD_HALL_REPORT".into());
            }
            if prompt == "venue" {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(["find-hall", "find-floor"].map(|job| {
                    (job.into(), "dispatch_work".into(), json!({
                        "brief":job, "request_id":job, "mode":"read_only",
                        "completes_request":true
                    }))
                }).to_vec());
                }
                gate.enter_and_wait("pair");
                return MockReply::Text(String::new());
            }
            if prompt.contains("new-location") {
                return MockReply::Text("HALL_V2".into());
            }
            if prompt.contains("find-floor") {
                if matches!(case, Case::RetryWorker | Case::RetryStored) {
                    if floors.fetch_add(1, Ordering::SeqCst) == 0 {
                        return MockReply::HttpStatus(
                            503,
                            "temporary outage".into(),
                        );
                    }
                    gate.enter_and_wait("retry");
                }
                return MockReply::Text("FLOOR_B".into());
            }
            if prompt.contains("find-hall") {
                return MockReply::Text("HALL_A".into());
            }
            MockReply::Text("No further action.".into())
        }),
    )
}

fn run(case: Case) {
    let tmp = tempfile::tempdir().unwrap();
    let gate = PromptGate::new();
    let server = server(case, Arc::clone(&gate));
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.set_autonomous_drain(true);
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let results = || engine.session(&router).unwrap().question_results;
    let persisted = || {
        SessionIndex::load(tmp.path())
            .unwrap()
            .get(&router)
            .unwrap()
            .question_results
            .clone()
    };
    let reports = || {
        server
            .recorded()
            .into_iter()
            .filter(|req| req.last_user.starts_with("[WorkEventBatch]"))
            .map(|req| req.last_user)
            .collect::<Vec<_>>()
    };
    let visible = |token: &str| {
        handle.chat_history().rows.iter().any(|line|
        matches!(line, ChatLine::Assistant {text,..} if text.contains(token)))
    };
    let idle = || {
        !handle.has_busy_session()
            && !handle.inner.is_session_busy_or_active(&router)
            && lock(&handle.inner.state.router_inboxes)
                .get(&router)
                .is_some_and(|inbox| {
                    !inbox.announcement_in_flight
                        && !inbox.flush_scheduled
                        && inbox.events.is_empty()
                        && inbox.in_flight.is_empty()
                })
    };
    handle
        .submit_router_message(&router, 51701, "venue")
        .unwrap();
    gate.wait_for_key("pair", TIMEOUT);
    wait_until(
        TIMEOUT,
        || {
            results().len() == 2
                && lock(&handle.inner.state.router_inboxes)
                    .get(&router)
                    .is_some_and(|i| i.events.len() == 2)
        },
        "two committed results before reporting",
    );
    gate.release("pair");
    gate.wait_for_key("first", TIMEOUT);
    let initial = persisted();
    let hall = initial.iter().find(|r| r.body.contains("HALL_A")).unwrap();
    let floor = initial
        .iter()
        .find(|r| r.worker_id != hall.worker_id)
        .unwrap();
    assert_eq!(hall.origin_message_id, floor.origin_message_id);
    assert!(
        hall.origin_message_id.is_some()
            && hall.delivered_to_chat
            && visible("HALL_A")
    );
    let first = reports();
    assert_eq!(first.len(), 1);
    assert!(first[0].contains("HALL_A"));
    let mut event = lock(&handle.inner.state.router_inboxes)
        .get(&router)
        .unwrap()
        .in_flight[0]
        .clone();
    event.observed_at_ms += 1;
    let duplicate = || {
        push_worker_work_event(
            &handle.inner.state,
            &router,
            event,
            Some(&engine),
        );
        schedule_router_inbox_flush(&handle.inner, &router);
    };
    let expected = match case {
        Case::Forbidden => {
            gate.release("first");
            wait_until(TIMEOUT, idle, "report finished after forbidden tool");
            let requests = server.recorded();
            let attempts: Vec<_> = requests
                .iter()
                .filter(|r| r.last_user.starts_with("[WorkEventBatch]"))
                .collect();
            assert_eq!(attempts.len(), 2, "{attempts:?}");
            assert!(
                attempts[1]
                    .last_tool_result
                    .as_deref()
                    .is_some_and(|s| s.contains("ANNOUNCEMENT_TOOL_FORBIDDEN")),
                "{attempts:?}"
            );
            assert_eq!(
                flowy_agent_core::AcceptanceQueue::new(tmp.path())
                    .all()
                    .unwrap()
                    .len(),
                2
            );
            assert_eq!(handle.child_works(&router).len(), 2);
            assert!(
                !requests
                    .iter()
                    .any(|req| req.last_user == "unexpected third")
            );
            assert!(visible("HALL_A") && visible("FLOOR_B"));
            assert!(persisted().iter().all(|r| r.summary_body.is_none()));
            return;
        }
        Case::During => {
            duplicate();
            gate.release("first");
            1
        }
        Case::After => {
            gate.release("first");
            wait_until(TIMEOUT, idle, "successful first delivery");
            assert!(visible("OLD_HALL_REPORT"));
            duplicate();
            1
        }
        Case::RetrySummary => {
            gate.release("first");
            2
        }
        Case::Revise | Case::RetryWorker | Case::RetryStored => {
            let (old, token) = if case == Case::Revise {
                handle
                    .revise_work(
                        &router,
                        &hall.worker_id,
                        "new-location",
                        "move-hall",
                    )
                    .unwrap();
                (hall, "HALL_V2")
            } else {
                assert!(floor.is_error);
                gate.wait_for_key("retry", TIMEOUT);
                if case == Case::RetryStored {
                    gate.release("first");
                    wait_until(
                        TIMEOUT,
                        || visible("OLD_FLOOR_FAILED"),
                        "first summary committed",
                    );
                    assert!(
                        persisted().iter().any(|r| r.summary_body.as_deref()
                            == Some("OLD_FLOOR_FAILED"))
                    );
                }
                gate.release("retry");
                (floor, "FLOOR_B")
            };
            wait_until(
                TIMEOUT,
                || results().iter().any(|r| r.body.contains(token)),
                "new worker result",
            );
            let fresh = persisted()
                .into_iter()
                .find(|r| r.worker_id == old.worker_id)
                .unwrap();
            assert_eq!(old.origin_message_id, fresh.origin_message_id);
            assert_ne!(old.submission_id, fresh.submission_id);
            assert_ne!(old.attempt_id, fresh.attempt_id);
            if case == Case::Revise {
                assert_ne!(old.receipt_id, fresh.receipt_id);
                assert!(fresh.contract_revision > old.contract_revision);
            } else {
                assert_eq!(old.receipt_id, fresh.receipt_id);
                assert_eq!(old.contract_revision, fresh.contract_revision);
            }
            let at_commit = persisted();
            let raw_shown = visible(token);
            if case != Case::RetryStored {
                gate.release("first");
            }
            gate.wait_for_key("second", TIMEOUT);
            let between = persisted();
            let shown = visible(token)
                && !visible("OLD_FLOOR_FAILED")
                && !visible("OLD_HALL_REPORT");
            gate.release("second");
            assert_no_old_summary(&at_commit);
            assert!(raw_shown);
            assert_no_old_summary(&between);
            assert!(shown);
            let latest = &reports()[1];
            assert!(latest.contains("FLOOR_B"));
            if case == Case::Revise {
                assert!(
                    latest.contains("HALL_V2") && !latest.contains("HALL_A")
                );
            } else {
                assert!(latest.contains("HALL_A"));
            }
            2
        }
    };
    wait_until(TIMEOUT, idle, "final announcement settlement");
    let posts = reports();
    assert_eq!(posts.len(), expected, "{case:?} {posts:?}");
    assert_eq!(handle.child_works(&router).len(), 2);
    assert_eq!(
        server
            .recorded()
            .iter()
            .filter(|r| r.last_user == "find-floor")
            .count(),
        if matches!(case, Case::RetryWorker | Case::RetryStored) {
            2
        } else {
            1
        }
    );
    let summary =
        if matches!(case, Case::Revise | Case::RetryWorker | Case::RetryStored)
        {
            "UPDATED_REPORT"
        } else {
            "OLD_HALL_REPORT"
        };
    assert!(visible(summary));
    assert_eq!(
        persisted()
            .iter()
            .filter(|r| r.summary_body.as_deref() == Some(summary))
            .count(),
        1
    );
    drop(engine);
    drop(handle);
    let reopened = AgentHandle::with_config(tmp.path().into(), server.config());
    reopened.select_session(&router).unwrap();
    assert!(reopened.chat_history().rows.iter().any(|line|
        matches!(line, ChatLine::Assistant {text,..} if text.contains(summary))));
    assert_eq!(reports().len(), expected);
}

fn assert_no_old_summary(results: &[QuestionResultRecord]) {
    assert!(
        results.iter().all(|r| r.summary_body.is_none()),
        "{results:?}"
    );
}

#[test]
fn sc03c_report_turn_rejects_dispatch_without_any_new_receipt() {
    run(Case::Forbidden);
}

#[test]
fn sc03c_duplicate_during_announcement_shares_the_existing_request() {
    run(Case::During);
}
#[test]
fn sc03c_duplicate_after_delivery_never_reposts_a_successful_summary() {
    run(Case::After);
}
#[test]
fn sc03c_announcement_503_retries_the_real_request_once() {
    run(Case::RetrySummary);
}
#[test]
fn sc03c_late_summary_never_covers_a_real_revision_even_between_reports() {
    run(Case::Revise);
}
#[test]
fn sc03c_worker_503_reclaim_checks_each_persisted_report() {
    run(Case::RetryWorker);
}

#[test]
fn sc03c_worker_503_reclaim_invalidates_already_saved_summary() {
    run(Case::RetryStored);
}

#[test]
fn sc03c_coalesced_replays_keep_each_question_with_its_own_evidence() {
    replay_two_questions(false);
}

#[test]
fn sc03c_conflicting_saved_scope_withholds_the_whole_announcement() {
    replay_two_questions(true);
}

fn replay_two_questions(conflicting_scope: bool) {
    let tmp = tempfile::tempdir().unwrap();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            let prompt = req.last_user.as_str();
            if prompt.starts_with("[WorkEventBatch]") {
                return MockReply::Text(if prompt.contains("north-one") {
                    "North report".into()
                } else {
                    "South report".into()
                });
            }
            if matches!(prompt, "north" | "south") {
                if req.last_tool_result.is_some() {
                    return MockReply::Text("Noted".into());
                }
                return MockReply::ToolCalls(["one", "two"].iter().map(|part| {
                let job = format!("{prompt}-{part}");
                (job.clone(), "dispatch_work".into(), json!({
                    "brief":job,"request_id":job,"mode":"read_only","completes_request":true
                }))
            }).collect());
            }
            MockReply::Text(format!("Result {prompt}"))
        }),
    );
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    let router = handle.create_router_session().unwrap();
    handle.select_session(&router).unwrap();
    handle.set_autonomous_drain(false);
    for (id, question) in [(52131, "north"), (52132, "south")] {
        handle.submit_router_message(&router, id, question).unwrap();
        wait_until(TIMEOUT, || !handle.has_busy_session(), "pair dispatched");
        assert_eq!(handle.pending_acceptances().len(), 2);
        for _ in 0..2 {
            handle.run_accepted_once().unwrap().unwrap();
            wait_until(
                TIMEOUT,
                || !handle.has_busy_session(),
                "member settled",
            );
            assert!(!handle.finish_accepted(true).unwrap());
        }
    }
    drop(handle);
    let handle = AgentHandle::with_config(tmp.path().into(), server.config());
    handle.select_session(&router).unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let records = engine.session(&router).unwrap().question_results;
    assert_eq!(records.len(), 4);
    if conflicting_scope {
        // Inject a conflict between two persisted scope records after delivery.
        let mut saved = engine.session(&router).unwrap();
        let north =
            saved.messages.iter().find(|m| m.text() == "north").unwrap();
        saved.submission_scopes.insert(
            north.id.clone(),
            TurnScope::project(Some("other".into()), tmp.path().to_owned()),
        );
        engine.insert_session(saved).unwrap();
    }
    let replay = || {
        for rec in &records {
            push_worker_work_event(
                &handle.inner.state,
                &router,
                WorkEvent {
                    worker_id: rec.worker_id.clone(),
                    submission_id: rec.submission_id.clone(),
                    result_key: Some(rec.result_key.clone()),
                    contract_revision: Some(rec.contract_revision),
                    origin_message_id: rec.origin_message_id.clone(),
                    kind: WorkEventKind::Completed,
                    observed_at_ms: now_ms(),
                },
                Some(&engine),
            );
        }
        handle.set_autonomous_drain(true);
        schedule_router_inbox_flush(&handle.inner, &router);
        wait_until(
            TIMEOUT,
            || {
                !handle.has_busy_session()
                    && lock(&handle.inner.state.router_inboxes)
                        .get(&router)
                        .is_some_and(|inbox| {
                            !inbox.announcement_in_flight
                                && !inbox.flush_scheduled
                                && inbox.events.is_empty()
                                && inbox.in_flight.is_empty()
                        })
            },
            "reports settled",
        );
    };
    replay();
    replay();
    let reports: Vec<_> = server
        .recorded()
        .into_iter()
        .filter(|r| r.last_user.starts_with("[WorkEventBatch]"))
        .map(|r| r.last_user)
        .collect();
    if conflicting_scope {
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert!(
            reports[0].contains("south-one")
                && reports[0].contains("south-two")
        );
        for r in records.iter().filter(|r| r.body.contains("north")) {
            assert!(
                !reports[0].contains(&r.worker_id)
                    && !reports[0].contains(&r.body)
            );
        }
        return;
    }
    assert_eq!(reports.len(), 2, "{reports:?}");
    for (question, other) in [("north", "south"), ("south", "north")] {
        assert_eq!(
            reports
                .iter()
                .filter(|body| {
                    body.contains(&format!("{question}-one"))
                        && body.contains(&format!("{question}-two"))
                        && !body.contains(other)
                })
                .count(),
            1,
            "{reports:?}"
        );
    }
    let committed = engine.session(&router).unwrap().question_results;
    assert_eq!(committed.len(), 4);
    assert_eq!(
        committed
            .iter()
            .filter(|r| r.summary_body.is_some())
            .count(),
        2
    );
}
