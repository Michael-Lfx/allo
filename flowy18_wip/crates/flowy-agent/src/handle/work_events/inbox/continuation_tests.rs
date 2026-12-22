//! Real Router turns, including the boundary between a final step and a user choice.

use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, PendingCard, SessionRecord,
};
use serde_json::json;

use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, ScratchDir, is_router_req,
    temp_dir, wait_idle, wait_until,
};
use crate::handle::{
    AgentHandle, CardAction, CardSelection, ChatLine, ChatLineRole,
    ChildWorkState, lock,
};

const REQUEST: &str = "核对周一培训的时间和会场，时间按北京时间列出。";
const FIRST: &str = "查询周一培训的时间和会场";
const MISSING: &str = "周一培训为北京时间九点。\n缺项：会场";
const QUESTION: &str = "请选择培训会场";
const NEXT: &str = "补入用户确认的北厅，保留北京时间九点";
const ANSWER: &str = "周一培训为北京时间九点，地点为北厅。";
const REPLACE: &str = "不用再核对培训了，只回复收到。";
const LIMIT: Duration = Duration::from_secs(8);

struct Training {
    handle: AgentHandle,
    router: String,
    gate: Arc<PromptGate>,
    server: RouterMockServer,
    root: ScratchDir,
}

impl Training {
    fn start(first_answer: &'static str) -> Self {
        let root = temp_dir("training-room");
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, barrier| {
                if !is_router_req(req) {
                    if req.last_user == FIRST {
                        barrier.enter_and_wait("training");
                        return MockReply::Text(first_answer.into());
                    }
                    if req.last_user == NEXT {
                        return MockReply::Text(ANSWER.into());
                    }
                    return MockReply::Text("Unexpected assignment".into());
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Text(
                        if req.last_user.contains(ANSWER) {
                            ANSWER
                        } else {
                            MISSING
                        }
                        .into(),
                    );
                }
                if req.last_tool_result.is_some() || req.last_user == REPLACE {
                    return MockReply::Text("收到。".into());
                }
                if req.last_user.starts_with("[GoalContinuation]") {
                    return MockReply::ToolCalls(vec![
                        (
                            "choose".into(),
                            "ask_user_choice".into(),
                            json!({
                                "prompt": QUESTION,
                                "impact_boundary": "只补充会场",
                                "options": [
                                    {"object_id": "north", "label": "北厅"},
                                    {"object_id": "south", "label": "南厅"}
                                ]
                            }),
                        ),
                        (
                            "premature".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "未确认前猜测会场", "mode": "read_only"
                            }),
                        ),
                    ]);
                }
                let (key, brief) = if req.last_user == REQUEST {
                    ("training-time", FIRST)
                } else if req.last_user.starts_with("[CardChoiceConfirmed]") {
                    ("training-room", NEXT)
                } else {
                    return MockReply::Text("Unexpected request".into());
                };
                MockReply::ToolCalls(vec![(
                    key.into(),
                    "dispatch_work".into(),
                    json!({
                        "brief": brief, "request_id": key, "mode": "read_only",
                        "completes_request": true
                    }),
                )])
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        handle.set_autonomous_drain(true);
        let router = handle.create_router_session().unwrap();
        handle
            .submit_router_message(&router, 93_001, REQUEST)
            .unwrap();
        gate.wait_for_key("training", LIMIT);
        wait_idle(&handle, &router, "original dispatch acknowledged");
        let task = Self {
            handle,
            router,
            gate,
            server,
            root,
        };
        assert_eq!(task.record().open_goals.len(), 0);
        assert_eq!(task.receipts().len(), 1);
        task
    }

    fn record(&self) -> SessionRecord {
        lock(&self.handle.inner.engine)
            .as_ref()
            .unwrap()
            .session(&self.router)
            .unwrap()
    }

    fn receipts(&self) -> Vec<AcceptedMessage> {
        AcceptanceQueue::new(self.root.to_path_buf())
            .all()
            .unwrap()
            .into_iter()
            .filter(|r| {
                r.router_session_id.as_deref() == Some(self.router.as_str())
            })
            .collect()
    }

    fn wait_for_results(&self, count: usize) {
        wait_until(
            LIMIT,
            || {
                !self.handle.has_active_claim()
                    && !self.handle.has_busy_session()
                    && self.record().question_results.len() == count
                    && lock(&self.handle.inner.state.router_inboxes)
                        .get(&self.router)
                        .is_none_or(|inbox| {
                            !inbox.announcement_in_flight
                                && inbox.events.is_empty()
                        })
            },
            "durable results and queue settlement",
        );
        let record = self.record();
        let receipts = self.receipts();
        assert_eq!(receipts.len(), count);
        for receipt in receipts {
            assert_eq!(receipt.attempts, 1);
            assert!(receipt.completed_at_ms.is_some());
            let result = record
                .question_results
                .iter()
                .find(|r| r.receipt_id.as_ref() == Some(&receipt.id))
                .unwrap();
            assert_eq!(
                receipt.target_session_id.as_ref(),
                Some(&result.worker_id)
            );
            assert!(result.submission_id.is_some());
            assert_eq!(receipt.submission_id, result.submission_id);
            assert_eq!(receipt.last_attempt_id, result.attempt_id);
            assert_eq!(
                result.origin_message_id,
                record.question_results[0].origin_message_id
            );
            assert!(result.origin_message_id.is_some());
        }
    }

    fn reopen(self) -> Self {
        drop(self.handle);
        let handle = AgentHandle::with_config(
            self.root.to_path_buf(),
            self.server.config(),
        );
        handle.select_session(&self.router).unwrap();
        handle.set_autonomous_drain(true);
        Self { handle, ..self }
    }

    fn assert_public(&self, expected: &str) {
        let history = self.handle.chat_history();
        assert!(history.rows.iter().enumerate().any(|(index, line)| {
            history.role_at(index) == ChatLineRole::PublicReply
                && matches!(line, ChatLine::Assistant { text, .. } if text.contains(expected))
        }), "missing {expected:?} from {:?}", history.rows);
    }

    fn wait_for_choice_or_idle(&self) {
        // Settlement releases the Worker before scheduling the Router flush. A
        // missing wake is observable when the inbox stays idle across its backoff.
        let mut quiet_since = std::time::Instant::now();
        let mut observed = self.server.recorded().len();
        wait_until(
            LIMIT,
            || {
                let current = self.server.recorded().len();
                let flushing = lock(&self.handle.inner.state.router_inboxes)
                    .get(&self.router)
                    .is_some_and(|inbox| {
                        inbox.flush_scheduled
                            || inbox.announcement_in_flight
                            || !inbox.events.is_empty()
                    });
                if flushing
                    || self.handle.has_busy_session()
                    || self.handle.has_active_claim()
                    || current != observed
                {
                    observed = current;
                    quiet_since = std::time::Instant::now();
                    return false;
                }
                !self.handle.root_pending_cards(&self.router).is_empty()
                    || quiet_since.elapsed() >= super::BUSY_BACKOFF_MAX * 2
            },
            "Router parks a choice or the settled queue becomes idle",
        );
    }

    fn assert_choice_settled(&self, chosen: &str) {
        self.wait_for_choice_or_idle();
        let disk = flowy_agent_core::SessionIndex::load(&self.root).unwrap();
        let router = disk.get(&self.router).unwrap();
        let visible = self.handle.root_pending_cards(&self.router);
        let requests = self.server.recorded();
        let reviews = requests
            .iter()
            .filter(|req| req.last_user.starts_with("[GoalContinuation]"))
            .count();
        assert_eq!(
            (
                reviews,
                visible.len(),
                router.pending_cards.len(),
                router.consumed_card_resolutions.contains(chosen)
            ),
            (1, 0, 0, true),
            "selected={chosen}, visible={visible:?}, disk={:?}, consumed={:?}, goals={:?}, requests={requests:?}",
            router.pending_cards,
            router.consumed_card_resolutions,
            router.open_goals,
        );
        let history = self.handle.chat_history();
        let answers = history
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, line)| {
                if let ChatLine::Assistant { text, .. } = line
                    && history.role_at(index) == ChatLineRole::PublicReply
                    && text.contains(ANSWER)
                {
                    return Some(text.as_str());
                }
                None
            })
            .collect::<Vec<_>>();
        assert_eq!(answers, [format!("{ANSWER}\n\n成员提交时的缺项：会场")]);
        let [goal] = router.open_goals.as_slice() else {
            panic!("expected one reviewed goal");
        };
        let receipts = self.receipts();
        let handled = super::super::result_settlement::reviewed_text_gap;
        assert!(handled(router, goal, &receipts));
        let mut unconfirmed = router.clone();
        unconfirmed.consumed_card_resolutions.remove(chosen);
        assert!(!handled(&unconfirmed, goal, &receipts));
        let mut more = router.clone();
        more.question_results
            .iter_mut()
            .find(|r| r.body == MISSING)
            .unwrap()
            .missing_items
            .push("日程".into());
        assert!(!handled(&more, goal, &receipts));
        let mut incomplete = goal.clone();
        incomplete.steps[1].failure_sig = Some("failed".into());
        assert!(!handled(router, &incomplete, &receipts));
        let mut unrelated = goal.clone();
        unrelated.steps[1].receipt_id = Some("other".into());
        assert!(!handled(router, &unrelated, &receipts));
        let mut wrong_attempt = receipts.clone();
        let original = wrong_attempt
            .iter_mut()
            .find(|r| Some(&r.id) == goal.steps[0].receipt_id.as_ref())
            .unwrap();
        original.last_attempt_id = None;
        assert!(!handled(router, goal, &wrong_attempt));
        let mut formal = receipts;
        formal
            .iter_mut()
            .find(|r| Some(&r.id) == goal.steps[0].receipt_id.as_ref())
            .unwrap()
            .expected_write_paths
            .push("venue.csv".into());
        assert!(!handled(router, goal, &formal));
    }

    fn assert_no_review(&self) {
        let requests = self.server.recorded();
        assert!(
            !requests
                .iter()
                .any(|r| r.last_user.starts_with("[GoalContinuation]")
                    || r.last_user.starts_with("[WorkEventBatch]"))
        );
        assert_eq!(self.handle.root_pending_cards(&self.router).len(), 0);
        assert_eq!(self.receipts().len(), 1);
    }
}

#[test]
fn sc03c_single_success_needs_no_review() {
    let task = Training::start(ANSWER);
    task.gate.release("training");
    task.wait_for_results(1);
    task.assert_public(ANSWER);
    task.assert_no_review();
    let task = task.reopen();
    task.wait_for_results(1);
    task.assert_public(ANSWER);
    task.assert_no_review();
    let requests = task.server.recorded();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests.iter().filter(|r| r.last_user == FIRST).count(), 1);
}

#[test]
fn sc03c_single_gap_asks_once_then_resumes_from_confirmed_choice() {
    let task = Training::start(MISSING);
    task.gate.release("training");
    task.wait_for_results(1);
    task.wait_for_choice_or_idle();
    let disk = flowy_agent_core::SessionIndex::load(&task.root).unwrap();
    let router = disk.get(&task.router).unwrap();
    let result = &router.question_results[0];
    assert_eq!(result.body, MISSING);
    assert_eq!(result.missing_items, ["会场"]);
    assert_eq!(result.receipt_id.as_ref(), Some(&task.receipts()[0].id));
    let requests = task.server.recorded();
    let reviews: Vec<_> = requests
        .iter()
        .filter(|r| r.last_user.starts_with("[GoalContinuation]"))
        .collect();
    assert_eq!(
        reviews.len(),
        1,
        "persisted gap {:?}, {} requests, {} pending choices",
        result.missing_items,
        requests.len(),
        router.pending_cards.len()
    );
    assert_eq!(requests.len(), 4);
    let review = reviews[0];
    assert!(
        review.last_user.contains(REQUEST) && review.last_user.contains("会场")
    );
    assert!(review.last_user.contains("北京时间九点"));
    assert!(
        review
            .tool_names
            .iter()
            .any(|name| name == "ask_user_choice")
    );
    assert_eq!(task.receipts().len(), 1);
    let cards = task.handle.root_pending_cards(&task.router);
    assert_eq!(cards.len(), 1);
    assert_eq!(cards[0].owner_session_id, task.router);
    let PendingCard::Disambiguation {
        card_id,
        prompt,
        options,
        ..
    } = &cards[0].card
    else {
        panic!("expected the missing venue choice")
    };
    assert_eq!(prompt, QUESTION);
    assert_eq!(options.len(), 2);
    let task = task.reopen();
    assert_eq!(task.handle.root_pending_cards(&task.router), cards);
    assert_eq!(task.receipts().len(), 1);
    assert_eq!(task.server.recorded().len(), 4);

    let resolve = || {
        task.handle.apply_card_action(CardAction::ResolveCard {
            session_id: task.router.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["north".into()],
            },
        })
    };
    resolve().unwrap();
    assert!(resolve().is_err());
    task.wait_for_results(2);
    task.assert_choice_settled(card_id);
    assert!(task.record().question_results.iter().any(|result| {
        result.body == ANSWER && result.missing_items.is_empty()
    }));
    let task = task.reopen();
    task.wait_for_results(2);
    task.assert_choice_settled(card_id);
    let requests = task.server.recorded();
    let resumes: Vec<_> = requests
        .iter()
        .filter(|r| {
            r.last_user.starts_with("[CardChoiceConfirmed]")
                && r.last_tool_result.is_none()
        })
        .collect();
    assert_eq!(resumes.len(), 1);
    assert!(
        resumes[0].last_user.contains("north")
            && !resumes[0].last_user.contains("south")
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.last_user.starts_with("[GoalContinuation]"))
            .count(),
        1
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| !is_router_req(r))
            .map(|r| r.last_user.as_str())
            .collect::<Vec<_>>(),
        [FIRST, NEXT]
    );
}

#[test]
fn sc03c_cancelled_step_cannot_wake_a_review() {
    let task = Training::start(MISSING);
    let worker = task.receipts().pop().unwrap().target_session_id.unwrap();
    task.handle.cancel_work(&task.router, &worker).unwrap();
    task.gate.release("training");
    wait_until(
        LIMIT,
        || {
            !task.handle.has_busy_session()
                && !task.handle.has_active_claim()
                && task.handle.child_works(&task.router).iter().any(|w| {
                    w.work_id == worker && w.state == ChildWorkState::Stopped
                })
        },
        "cancelled worker settles",
    );
    assert!(task.receipts()[0].cancelled);
    task.assert_no_review();
    let task = task.reopen();
    task.assert_no_review();
}

#[test]
fn sc03c_later_instruction_preempts_a_late_gap() {
    let task = Training::start(MISSING);
    task.handle
        .submit_router_message(&task.router, 93_002, REPLACE)
        .unwrap();
    wait_idle(&task.handle, &task.router, "new instruction acknowledged");
    assert!(
        task.server
            .recorded()
            .iter()
            .any(|r| r.last_user == REPLACE)
    );
    task.gate.release("training");
    task.wait_for_results(1);
    assert_eq!(task.record().question_results[0].missing_items, ["会场"]);
    task.assert_no_review();
    let task = task.reopen();
    task.wait_for_results(1);
    task.assert_no_review();
}

mod progress_query_tests;
