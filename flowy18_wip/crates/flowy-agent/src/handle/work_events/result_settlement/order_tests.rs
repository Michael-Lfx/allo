//! Settlement boundaries. Use real dispatch, journal leases, and Router writes.
//! The Worker transcript and terminal outcome are injected instead of running a model.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use flowy_agent_core::{
    SessionIndex, SessionOrigin, SessionRole, SubmissionAttribution,
};
use flowy_agent_store::WorkQueueStatus;

use super::*;
use crate::handle::{
    AgentHandle, AgentWorkspace, ChatLine, ChatLineRole, LlmConfig,
    router::{DispatchWorkRequest, DispatchWorkResult},
    work::WorkSlotLease,
};

const ROUTER: &str = "order-router";
const QUESTION: &str = "submission-00000000000000000000000000000100";
const DRAFT: &str = "The east count is known but the west count failed.";
const FRESH: &str = "Both counts have been checked.";

#[derive(Clone, Copy)]
struct Turn {
    sub: &'static str,
    body: &'static str,
    failed: bool,
}

const EAST: Turn = Turn {
    sub: "submission-00000000000000000000000000000101",
    body: "East counted 17.",
    failed: false,
};

const FIRST: Turn = Turn {
    sub: "submission-00000000000000000000000000000102",
    body: "West counted 19.",
    failed: false,
};

const FAILED: Turn = Turn {
    body: "chat.status_error",
    failed: true,
    ..FIRST
};

const SECOND: Turn = Turn {
    sub: "submission-00000000000000000000000000000103",
    body: "West counted 23.",
    failed: false,
};

fn message(id: &str, role: Role, text: &str) -> Message {
    Message {
        id: id.into(),
        role,
        source: if role == Role::User {
            MessageSource::User
        } else {
            MessageSource::Model {
                provider: "offline".into(),
                model: "history".into(),
            }
        },
        content: vec![ContentBlock::text(text)],
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

struct Fixture {
    leases: RefCell<HashMap<(String, &'static str), WorkSlotLease>>,
    attempts: RefCell<HashMap<(String, &'static str), String>>,
    handle: AgentHandle,
    queue: AcceptanceQueue,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        flowy_core::fs::create_dir_all(root.path().join("sessions")).unwrap();
        let router = SessionRecord {
            id: ROUTER.into(),
            role: SessionRole::Router,
            origin: SessionOrigin::Home,
            messages: vec![message(QUESTION, Role::User, "Give both counts.")],
            ..Default::default()
        };
        SessionIndex {
            active: Some(ROUTER.into()),
            sessions: vec![router],
            ..Default::default()
        }
        .save(root.path())
        .unwrap();
        Self::open(root)
    }

    fn open(root: tempfile::TempDir) -> Self {
        let handle =
            AgentHandle::with_config(root.path().into(), LlmConfig::default());
        handle.set_autonomous_drain(false);
        handle.select_session(ROUTER).unwrap();
        Self {
            leases: RefCell::new(HashMap::new()),
            attempts: RefCell::new(HashMap::new()),
            handle,
            queue: AcceptanceQueue::new(root.path()),
            root,
        }
    }

    fn reopen(self) -> Self {
        let Self {
            leases,
            attempts,
            handle,
            queue: _,
            root,
        } = self;
        assert!(leases.borrow().is_empty());
        drop(leases);
        drop(handle);
        let reopened = Self::open(root);
        *reopened.attempts.borrow_mut() = attempts.into_inner();
        reopened
    }

    fn attempt(&self, work: &DispatchWorkResult, turn: Turn) -> String {
        self.attempts
            .borrow()
            .get(&(work.receipt_id.clone(), turn.sub))
            .expect("SQL attempt must be bound first")
            .clone()
    }

    fn engine(&self) -> Arc<Engine> {
        lock(&self.handle.inner.engine).clone().unwrap()
    }

    fn dispatch(&self, brief: &str) -> DispatchWorkResult {
        self.handle
            .inner
            .dispatch_work_from_router(
                ROUTER,
                DispatchWorkRequest {
                    brief: brief.into(),
                    request_id: Some(brief.into()),
                    caller_submission_id: Some(QUESTION.into()),
                    ..Default::default()
                },
            )
            .unwrap()
    }

    fn revise(&self, old: &DispatchWorkResult) -> DispatchWorkResult {
        let next = self
            .handle
            .revise_work(ROUTER, &old.work_id, "Recount west.", "recount")
            .unwrap();
        assert_eq!(next.work_id, old.work_id);
        assert_ne!(next.receipt_id, old.receipt_id);
        next
    }

    fn bind(&self, work: &DispatchWorkResult, turn: Turn) {
        let engine = self.engine();
        let mut worker = engine.session(&work.work_id).unwrap();
        let (lease, attempt) = self
            .handle
            .inner
            .state
            .work_pool
            .claim_work_for_test(&worker, &work.receipt_id, turn.sub, 60_000)
            .unwrap();
        let receipt = self
            .queue
            .take(&work.receipt_id, &attempt, now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert!(
            self.queue
                .bind(&receipt.id, &attempt, &work.work_id, turn.sub, now_ms())
                .unwrap()
        );
        assert_eq!(receipt.origin_message_id.as_deref(), Some(QUESTION));
        let revision = worker.current_task_version();
        assert_eq!(receipt.expected_task_version, Some(revision));
        worker.work_contract.get_or_insert_default().revision = revision;
        worker
            .submission_revisions
            .insert(turn.sub.into(), revision);
        worker.submission_attributions.insert(
            turn.sub.into(),
            SubmissionAttribution {
                receipt_id: Some(receipt.id.clone()),
                attempt_id: Some(attempt.clone()),
                router_session_id: receipt.router_session_id,
                origin_message_id: receipt.origin_message_id,
                dispatch_identity: receipt.dispatch_identity,
            },
        );
        let mut user = message(turn.sub, Role::User, "Give the count.");
        user.dispatch_receipt_id = Some(receipt.id);
        worker.messages.push(user);
        let outcome = if turn.failed {
            worker.status = TurnState::Error {
                message: turn.body.into(),
            };
            SubmissionOutcome::Failed {
                message: turn.body.into(),
            }
        } else {
            worker.status = TurnState::Completed;
            worker.messages.push(message(
                &format!("reply-{}", turn.sub),
                Role::Assistant,
                turn.body,
            ));
            SubmissionOutcome::Completed
        };
        worker.submission_outcomes.insert(turn.sub.into(), outcome);
        engine.insert_session(worker).unwrap();
        let key = (work.receipt_id.clone(), turn.sub);
        self.attempts.borrow_mut().insert(key.clone(), attempt);
        self.leases.borrow_mut().insert(key, lease);
    }

    fn finish(&self, work: &DispatchWorkResult, turn: Turn) {
        let attempt = self.attempt(work, turn);
        let mut lease = self
            .leases
            .borrow_mut()
            .remove(&(work.receipt_id.clone(), turn.sub))
            .expect("SQL work lease must be active before finish");
        assert!(
            self.queue
                .complete(&work.receipt_id, &attempt, now_ms())
                .unwrap()
        );
        let status = if turn.failed {
            WorkQueueStatus::Failed
        } else {
            WorkQueueStatus::Completed
        };
        assert!(lease.settle(status));
    }

    fn write(
        &self,
        input: CommitResultInput<'_>,
    ) -> Option<QuestionResultRecord> {
        let written = commit_worker_question_result(
            &self.engine(),
            &self.handle.inner.state,
            input,
        )
        .unwrap()
        .map(|outcome| outcome.record);
        let disk = self.results();
        if let Some(saved) = &written {
            assert!(disk.contains(saved));
        }
        written
    }

    fn results(&self) -> Vec<QuestionResultRecord> {
        let disk = SessionIndex::load(self.root.path()).unwrap();
        let saved = &disk.get(ROUTER).unwrap().question_results;
        assert_eq!(
            &self.engine().session(ROUTER).unwrap().question_results,
            saved
        );
        saved.clone()
    }

    fn replies(&self) -> String {
        let history = self.handle.chat_history();
        history
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, line)| match line {
                ChatLine::Assistant { text, .. }
                    if history.role_at(index) == ChatLineRole::PublicReply =>
                {
                    Some(text.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn commit(
        &self,
        work: &DispatchWorkResult,
        turn: Turn,
    ) -> QuestionResultRecord {
        let attempt = self.attempt(work, turn);
        let rec = self.write(input(work, turn, &attempt)).unwrap();
        assert_eq!(rec.submission_id.as_deref(), Some(turn.sub));
        assert_eq!(rec.receipt_id.as_ref(), Some(&work.receipt_id));
        assert_eq!(rec.attempt_id.as_deref(), Some(attempt.as_str()));
        assert_eq!(rec.origin_message_id.as_deref(), Some(QUESTION));
        assert_eq!(rec.body, turn.body);
        assert!(rec.delivered_to_chat);
        rec
    }

    fn announce(
        &self,
        evidence: &[QuestionResultRecord],
        id: &str,
        body: &str,
    ) {
        self.announce_turns(evidence, id, None, None, &[(body, None)], false);
    }

    fn announce_turns(
        &self,
        evidence: &[QuestionResultRecord],
        id: &str,
        turn: Option<&str>,
        scope: Option<&str>,
        replies: &[(&str, Option<&str>)],
        with_tool: bool,
    ) {
        let batch: Vec<_> = evidence.iter().map(event).collect();
        let mut event = message(id, Role::User, "Report both counts.");
        event.turn_id = turn.map(str::to_owned);
        event.source = MessageSource::SystemEvent {
            event_kind: "work_event_batch".into(),
        };
        let engine = self.engine();
        assert!(
            engine
                .append_message_with_scope(ROUTER, event, scope)
                .unwrap()
        );
        if with_tool {
            for msg in read_turn(turn.unwrap()) {
                assert!(engine.append_message(ROUTER, msg).unwrap());
            }
        }
        for (index, &(body, reply_turn)) in replies.iter().enumerate() {
            let mut reply =
                message(&format!("answer-{id}-{index}"), Role::Assistant, body);
            reply.turn_id = reply_turn.map(str::to_owned);
            assert!(engine.append_message(ROUTER, reply).unwrap());
        }
        reconcile_successful_announcement(
            &self.handle.inner,
            &engine,
            ROUTER,
            &batch,
            evidence,
            Some(id),
        );
    }
}

fn input<'a>(
    work: &'a DispatchWorkResult,
    turn: Turn,
    attempt: &'a str,
) -> CommitResultInput<'a> {
    CommitResultInput {
        router_id: ROUTER,
        worker_id: &work.work_id,
        receipt_id: Some(&work.receipt_id),
        attempt_id: Some(attempt),
        submission_id: Some(turn.sub),
        is_error: turn.failed,
        error_body: turn.failed.then_some(turn.body),
    }
}

fn event(record: &QuestionResultRecord) -> WorkEvent {
    WorkEvent {
        worker_id: record.worker_id.clone(),
        submission_id: record.submission_id.clone(),
        contract_revision: Some(record.contract_revision),
        origin_message_id: record.origin_message_id.clone(),
        result_key: Some(record.result_key.clone()),
        kind: if record.is_error {
            WorkEventKind::Failed
        } else {
            WorkEventKind::Completed
        },
        observed_at_ms: now_ms(),
    }
}

#[test]
fn sc03c_revision_preserves_original_then_only_accepts_the_new_receipt() {
    let f = Fixture::new();
    let old = f.dispatch("Count west.");
    f.bind(&old, FIRST);
    let original = f.commit(&old, FIRST);
    f.finish(&old, FIRST);
    assert_eq!(original.contract_revision, 1);
    assert_eq!(f.replies().matches(FIRST.body).count(), 1);
    let new = f.revise(&old);
    assert_eq!(f.results().as_slice(), std::slice::from_ref(&original));
    f.bind(&new, SECOND);
    let before = f.results();
    let old_attempt = f.attempt(&old, FIRST);
    // A delayed callback from the original lease must not change the
    // already-delivered verdict, even before the new result is committed.
    let _ = f.write(CommitResultInput {
        is_error: true,
        error_body: Some("stale failure"),
        ..input(&old, FIRST, &old_attempt)
    });
    assert_eq!(f.results(), before);
    let revised = f.commit(&new, SECOND);
    f.finish(&new, SECOND);
    assert_eq!(revised.contract_revision, 2);
    assert_ne!(revised.result_key, original.result_key);
    assert_eq!(f.results(), [revised]);
}

#[test]
fn sc03c_anonymous_failure_cannot_borrow_the_revised_receipt() {
    let f = Fixture::new();
    let old = f.dispatch("Count west.");
    f.bind(&old, FIRST);
    f.commit(&old, FIRST);
    f.finish(&old, FIRST);
    let new = f.revise(&old);
    f.bind(&new, SECOND);
    let before = f.results();
    let new_attempt = f.attempt(&new, SECOND);
    let anonymous = CommitResultInput {
        submission_id: None,
        attempt_id: None,
        is_error: true,
        error_body: Some("stale failure"),
        ..input(&new, SECOND, &new_attempt)
    };
    let _ = f.write(anonymous);
    assert_eq!(f.results(), before);
    f.commit(&new, SECOND);
    f.finish(&new, SECOND);
    let expected = f.results();
    let _ = f.write(CommitResultInput {
        receipt_id: None,
        submission_id: None,
        attempt_id: None,
        is_error: true,
        error_body: Some("unbound failure"),
        ..input(&new, SECOND, &new_attempt)
    });
    assert_eq!(f.results(), expected);
    assert_eq!(f.reopen().results(), expected);
}

#[test]
fn sc03c_conflicting_scope_or_version_cannot_verify_the_submission() {
    for conflict in ["router", "scope", "version"] {
        let f = Fixture::new();
        let work = f.dispatch("Count west.");
        f.bind(&work, FIRST);
        let engine = f.engine();
        let mut worker = engine.session(&work.work_id).unwrap();
        match conflict {
            "router" => {
                worker
                    .submission_attributions
                    .get_mut(FIRST.sub)
                    .unwrap()
                    .router_session_id = Some("other-router".into());
            }
            "scope" => {
                worker
                    .turn_context_scopes
                    .insert(FIRST.sub.into(), "project:other".into());
            }
            _ => {
                worker.submission_revisions.insert(FIRST.sub.into(), 2);
            }
        }
        engine.insert_session(worker).unwrap();
        let before = f.results();
        let attempt = f.attempt(&work, FIRST);
        let _ = f.write(input(&work, FIRST, &attempt));
        assert_eq!(f.results(), before, "conflict={conflict}");
        let disk = SessionIndex::load(f.root.path()).unwrap();
        assert_eq!(
            disk.get(&work.work_id).unwrap().submission_outcomes[FIRST.sub],
            SubmissionOutcome::Completed
        );
        assert!(!f.replies().contains(FIRST.body));
        f.finish(&work, FIRST);
        drop(engine);
        assert_eq!(f.reopen().results(), before);
    }
}

// Controlled same-key replacement. This drives the journal explicitly and
// does not assume the scheduler retries every failed turn.
fn reclaim(f: &Fixture, work: &DispatchWorkResult) {
    let first_attempt = f.attempt(work, FIRST);
    let mut first_lease = f
        .leases
        .borrow_mut()
        .remove(&(work.receipt_id.clone(), FIRST.sub))
        .expect("SQL work lease must be active before reclaim");
    assert!(
        f.queue
            .release(&work.receipt_id, &first_attempt, now_ms(), 0)
            .unwrap()
    );
    assert!(first_lease.settle(WorkQueueStatus::Queued));
    f.bind(work, SECOND);
    let second_attempt = f.attempt(work, SECOND);
    let claimed = f.queue.get(&work.receipt_id).unwrap().unwrap();
    assert_eq!(claimed.attempts, 2);
    assert_eq!(claimed.submission_id.as_deref(), Some(SECOND.sub));
    assert_eq!(
        claimed.last_attempt_id.as_deref(),
        Some(second_attempt.as_str())
    );
    assert_ne!(second_attempt, first_attempt);
}

#[test]
fn sc03c_reclaimed_lease_rejects_old_attempt_and_old_submission() {
    let f = Fixture::new();
    let work = f.dispatch("Count west.");
    f.bind(&work, FAILED);
    f.commit(&work, FAILED);
    reclaim(&f, &work);
    let first_attempt = f.attempt(&work, FAILED);
    let second_attempt = f.attempt(&work, SECOND);
    let before = f.results();
    let stale = CommitResultInput {
        attempt_id: Some(&first_attempt),
        ..input(&work, SECOND, &second_attempt)
    };
    let _ = f.write(stale);
    assert_eq!(f.results(), before);
    let fresh = f.commit(&work, SECOND);
    f.finish(&work, SECOND);
    for attempt in [
        Some(first_attempt.as_str()),
        Some(second_attempt.as_str()),
        None,
    ] {
        let _ = f.write(CommitResultInput {
            attempt_id: attempt,
            ..input(&work, FAILED, &first_attempt)
        });
        assert_eq!(f.results().as_slice(), std::slice::from_ref(&fresh));
    }
    assert_eq!(f.reopen().results(), [fresh]);
}

#[test]
fn sc03c_unbound_saved_reply_is_display_only() {
    use crate::handle::router_tests::common::wait_until;
    use crate::handle::work_events::{
        push_worker_work_event, schedule_router_inbox_flush,
    };

    let f = Fixture::new();
    let engine = f.engine();
    let reply = QuestionResultRecord {
        worker_id: "west".into(),
        origin_message_id: Some(QUESTION.into()),
        contract_revision: 1,
        result_key: "sub:west".into(),
        body: FIRST.body.into(),
        ..Default::default()
    };
    engine
        .insert_session(SessionRecord {
            id: reply.worker_id.clone(),
            role: SessionRole::Worker,
            root_session_id: Some(ROUTER.into()),
            origin: SessionOrigin::Home,
            active_task_version: Some(1),
            ..Default::default()
        })
        .unwrap();
    engine
        .record_question_result(ROUTER, reply.clone())
        .unwrap();
    let replay = |ev: WorkEvent| {
        let router = engine.session(ROUTER).unwrap();
        assert!(result_for_event(&router, &ev).is_none());
        push_worker_work_event(
            &f.handle.inner.state,
            ROUTER,
            ev,
            Some(&engine),
        );
        schedule_router_inbox_flush(&f.handle.inner, ROUTER);
        wait_until(
            std::time::Duration::from_secs(5),
            || {
                lock(&f.handle.inner.state.router_inboxes)
                    .get(ROUTER)
                    .is_some_and(|i| {
                        i.events.is_empty()
                            && i.in_flight.is_empty()
                            && !i.announcement_in_flight
                            && !i.flush_scheduled
                    })
            },
            "inbox consumed the saved reply event",
        );
    };
    f.handle.set_autonomous_drain(true);
    for mismatch in [
        WorkEvent {
            origin_message_id: None,
            ..event(&reply)
        },
        WorkEvent {
            contract_revision: Some(2),
            ..event(&reply)
        },
        WorkEvent {
            result_key: Some("another".into()),
            ..event(&reply)
        },
        WorkEvent {
            submission_id: Some(SECOND.sub.into()),
            ..event(&reply)
        },
    ] {
        replay(mismatch);
        assert_eq!(f.results().as_slice(), std::slice::from_ref(&reply));
    }
    replay(event(&reply));
    replay(event(&reply));
    let expected = QuestionResultRecord {
        delivered_to_chat: true,
        ..reply
    };
    assert_eq!(f.results().as_slice(), std::slice::from_ref(&expected));
    assert_eq!(f.replies().matches(FIRST.body).count(), 1);
    assert_eq!(f.queue.all().unwrap().len(), 0);
    drop(engine);
    let reopened = f.reopen();
    assert_eq!(reopened.results(), [expected]);
    assert_eq!(reopened.replies().matches(FIRST.body).count(), 1);
}

#[test]
fn sc03c_event_key_alone_cannot_authorize_another_submission_or_origin() {
    let f = Fixture::new();
    let work = f.dispatch("Count west.");
    f.bind(&work, FAILED);
    let previous = f.commit(&work, FAILED);
    reclaim(&f, &work);
    let current = f.commit(&work, SECOND);
    f.finish(&work, SECOND);
    assert_eq!(previous.result_key, current.result_key);
    assert_eq!(previous.contract_revision, current.contract_revision);
    let router = f.engine().session(ROUTER).unwrap();
    assert_eq!(result_for_event(&router, &event(&current)), Some(&current));
    for wrong in [
        event(&previous),
        WorkEvent {
            submission_id: None,
            ..event(&current)
        },
        WorkEvent {
            origin_message_id: Some("another-question".into()),
            ..event(&current)
        },
        WorkEvent {
            contract_revision: Some(2),
            ..event(&current)
        },
    ] {
        assert_eq!(result_for_event(&router, &wrong), None, "{wrong:?}");
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Replacement {
    Revision,
    Reclaim,
}

fn check_visible_pair(f: &Fixture) {
    let current = f.results();
    assert_eq!(current.len(), 2);
    for turn in [EAST, SECOND] {
        let record = current
            .iter()
            .find(|r| r.submission_id.as_deref() == Some(turn.sub))
            .unwrap();
        assert_eq!(record.body, turn.body);
        assert!(record.delivered_to_chat && !record.is_error);
        assert_eq!(record.summary_body, None);
    }
    let visible = f.replies();
    assert!(!visible.contains(DRAFT), "{visible}");
    for turn in [EAST, SECOND] {
        assert_eq!(visible.matches(turn.body).count(), 1, "{visible}");
    }
}

fn check_summary(replacement: Replacement, late: bool, anchor_east: bool) {
    let f = Fixture::new();
    // Core stores the summary on the lexically first key, independent of
    // arrival order. Assign the roles after dispatch to exercise both slots.
    let first = f.dispatch("Count group one.");
    let second = f.dispatch("Count group two.");
    assert_ne!(first.work_id, second.work_id);
    let (east, west) = if (first.receipt_id < second.receipt_id) == anchor_east
    {
        (first, second)
    } else {
        (second, first)
    };
    f.bind(&east, EAST);
    let stable = f.commit(&east, EAST);
    f.finish(&east, EAST);
    f.bind(&west, FAILED);
    let failed = f.commit(&west, FAILED);
    let batch = [stable.clone(), failed.clone()];
    let draft_id = "submission-00000000000000000000000000000104";
    if !late {
        f.announce(&batch, draft_id, DRAFT);
        let anchored = f.results();
        let anchor = anchored
            .iter()
            .find(|r| r.summary_body.as_deref() == Some(DRAFT))
            .unwrap();
        assert_eq!(anchor.worker_id == east.work_id, anchor_east);
        assert_eq!(anchor.summary_result_keys.len(), 2);
        assert_eq!(f.replies().matches(DRAFT).count(), 1);
    }
    let next = match replacement {
        Replacement::Revision => {
            f.finish(&west, FAILED);
            let revised = f.revise(&west);
            f.bind(&revised, SECOND);
            revised
        }
        Replacement::Reclaim => {
            reclaim(&f, &west);
            west
        }
    };
    let current = f.commit(&next, SECOND);
    assert_eq!(
        current.result_key == failed.result_key,
        replacement == Replacement::Reclaim
    );
    check_visible_pair(&f);
    f.finish(&next, SECOND);
    if late {
        let before = f.results();
        f.announce(&batch, draft_id, DRAFT);
        assert_eq!(f.results(), before);
        // The replacement could also race the interval after the host
        // checks the prompt and before the Engine takes its write lock.
        assert!(
            !f.engine()
                .record_question_summary_for_results(
                    ROUTER,
                    QUESTION,
                    &batch,
                    DRAFT.to_owned()
                )
                .unwrap()
        );
        assert_eq!(f.results(), before);
    }
    check_visible_pair(&f);
    let f = f.reopen();
    check_visible_pair(&f);
    f.announce(
        &[stable, current],
        "submission-00000000000000000000000000000105",
        FRESH,
    );
    let updated = f.results();
    assert_eq!(
        updated
            .iter()
            .filter(|r| r.summary_body.as_deref() == Some(FRESH))
            .count(),
        1
    );
    assert_eq!(f.replies().matches(FRESH).count(), 1);
    f.commit(&next, SECOND);
    assert_eq!(f.results(), updated);
    let f = f.reopen();
    assert_eq!(f.results(), updated);
    assert_eq!(f.replies().matches(FRESH).count(), 1);
}

#[test]
fn sc03c_stored_summary_cannot_hide_a_replacement_on_either_anchor() {
    for replacement in [Replacement::Revision, Replacement::Reclaim] {
        for anchor_east in [false, true] {
            check_summary(replacement, false, anchor_east);
        }
    }
}

#[test]
fn sc03c_late_summary_cannot_use_a_surviving_member_to_cover_a_replacement() {
    for replacement in [Replacement::Revision, Replacement::Reclaim] {
        for anchor_east in [false, true] {
            check_summary(replacement, true, anchor_east);
        }
    }
}

#[test]
fn sc03c_equivalent_replay_and_legitimate_revision_survive_reopening() {
    let f = Fixture::new();
    let old = f.dispatch("Count west.");
    f.bind(&old, FIRST);
    let original = f.commit(&old, FIRST);
    f.finish(&old, FIRST);
    let f = f.reopen();
    assert_eq!(f.results(), [original]);
    assert_eq!(f.replies().matches(FIRST.body).count(), 1);
    let new = f.revise(&old);
    f.bind(&new, SECOND);
    let revised = f.commit(&new, SECOND);
    f.finish(&new, SECOND);
    let expected = f.results();
    assert_eq!(expected, [revised]);
    let old_attempt = f.attempt(&old, FIRST);
    for _ in 0..2 {
        let _ = f.write(input(&old, FIRST, &old_attempt));
        assert_eq!(f.results(), expected);
        f.commit(&new, SECOND);
        assert_eq!(f.results(), expected);
    }
    let f = f.reopen();
    assert_eq!(f.results(), expected);
    assert_eq!(f.replies().matches(SECOND.body).count(), 1);
    assert!(!f.replies().contains(FIRST.body));
}

// Controlled transcript and scope conflicts, injected after actual dispatch.
// A window change alone must not invalidate the original Home question.
const REPORT: &str = "submission-00000000000000000000000000000106";

fn read_turn(turn: &str) -> [Message; 2] {
    let mut call = message("read-call", Role::Assistant, "");
    call.turn_id = Some(turn.into());
    call.content = vec![ContentBlock::ToolCall {
        id: "read".into(),
        name: "read_file".into(),
        arguments: "{}".into(),
    }];
    let mut result = message("read-result", Role::User, "");
    result.turn_id = Some(turn.into());
    result.source = MessageSource::Tool {
        tool: "read_file".into(),
    };
    result.content = vec![ContentBlock::ToolResult {
        tool_call_id: "read".into(),
        content: vec![ContentBlock::text("19")],
        is_error: Some(false),
        artifact: None,
    }];
    [call, result]
}

fn record_question_scope(f: &Fixture, scope: &str) {
    let engine = f.engine();
    let mut router = engine.session(ROUTER).unwrap();
    router
        .turn_context_scopes
        .insert(QUESTION.into(), scope.into());
    engine.insert_session(router).unwrap();
    let disk = SessionIndex::load(f.root.path()).unwrap();
    assert_eq!(
        disk.get(ROUTER).unwrap().turn_context_scopes[QUESTION],
        scope
    );
}

#[test]
fn sc03c_conflicting_original_question_scope_prevents_settlement() {
    let f = Fixture::new();
    let work = f.dispatch("Count west.");
    let gap = Turn {
        body: "West counted 19.\n缺项：区域汇总",
        ..FIRST
    };
    f.bind(&work, gap);
    let worker = f.engine().session(&work.work_id).unwrap();
    assert_eq!(worker.origin, SessionOrigin::Home);
    record_question_scope(&f, "project:other");
    let before = f.results();
    let attempt = f.attempt(&work, gap);
    let _ = f.write(input(&work, gap, &attempt));
    assert_eq!(f.results(), before);
    let disk = SessionIndex::load(f.root.path()).unwrap();
    assert_eq!(
        disk.get(&work.work_id).unwrap().submission_outcomes,
        worker.submission_outcomes
    );
    f.finish(&work, gap);
    let f = f.reopen();
    assert_eq!(f.results(), before);
    assert!(!f.replies().contains("区域汇总"));
}

fn committed_pair(f: &Fixture) -> [QuestionResultRecord; 2] {
    [("Count east.", EAST), ("Count west.", SECOND)].map(|(brief, turn)| {
        let work = f.dispatch(brief);
        f.bind(&work, turn);
        let record = f.commit(&work, turn);
        f.finish(&work, turn);
        record
    })
}

#[test]
fn sc03c_switching_projects_keeps_the_home_question_and_untagged_report() {
    let f = Fixture::new();
    record_question_scope(&f, "home");
    let workspace = tempfile::tempdir().unwrap();
    let other = f
        .handle
        .create_router_project_session(AgentWorkspace {
            project_id: "other".into(),
            root: workspace.path().into(),
        })
        .unwrap();
    f.handle.select_session(&other).unwrap();
    let pair = committed_pair(&f);
    assert_eq!(f.results(), pair);
    f.announce(&pair, REPORT, FRESH);
    let saved = f.results();
    assert_eq!(
        saved
            .iter()
            .filter(|r| r.summary_body.as_deref() == Some(FRESH))
            .count(),
        1
    );
    let f = f.reopen();
    assert_eq!(f.results(), saved);
    assert_eq!(f.replies().matches(FRESH).count(), 1);

    // The same scope also supports tagged reports after a User-role tool result.
    let body = "Both counts were read locally.";
    f.announce_turns(
        &saved,
        "submission-00000000000000000000000000000107",
        Some("read-turn"),
        Some("home"),
        &[(body, Some("read-turn"))],
        true,
    );
    assert_eq!(f.replies().matches(body).count(), 1);
    assert_eq!(f.reopen().replies().matches(body).count(), 1);
}

fn check_report_scope(question: &str, report: &str) {
    let f = Fixture::new();
    let pair = committed_pair(&f);
    record_question_scope(&f, question);
    f.announce_turns(
        &pair,
        REPORT,
        Some("new"),
        Some(report),
        &[(DRAFT, Some("new"))],
        false,
    );
    assert_eq!(f.results(), pair, "question={question} report={report}");
    let f = f.reopen();
    assert_eq!(f.results(), pair);
    assert!(!f.replies().contains(DRAFT));
}

#[test]
fn sc03c_announcement_rechecks_the_original_question_scope() {
    check_report_scope("project:other", "home");
}

#[test]
fn sc03c_announcement_rejects_a_conflicting_report_scope() {
    check_report_scope("home", "project:other");
}

// Last physical position does not imply the same turn. Keep old and new
// messages under one Worker with the same originating question.
fn check_worker_turn(has_current: bool) {
    let f = Fixture::new();
    let first = f.dispatch("Count west.");
    f.bind(&first, FIRST);
    let old = f.commit(&first, FIRST);
    f.finish(&first, FIRST);
    let revised = f.revise(&first);
    f.bind(&revised, SECOND);
    let engine = f.engine();
    let mut worker = engine.session(&first.work_id).unwrap();
    let mut turn = "old";
    for msg in &mut worker.messages {
        if msg.id == SECOND.sub {
            turn = "new";
        }
        msg.turn_id = Some(turn.into());
    }
    let answer = worker.messages.pop().unwrap();
    assert_eq!(answer.text(), SECOND.body);
    if has_current {
        worker.messages.extend(read_turn("new"));
        worker.messages.push(answer);
    }
    let mut late =
        message("late", Role::Assistant, "West counted 19.\n缺项：旧汇总");
    late.turn_id = Some("old".into());
    worker.messages.push(late);
    engine.insert_session(worker).unwrap();
    drop(engine);
    let expected = if has_current {
        let current = f.commit(&revised, SECOND);
        assert_eq!(current.missing_items, Vec::<String>::new());
        current
    } else {
        let attempt = f.attempt(&revised, SECOND);
        let _ = f.write(input(&revised, SECOND, &attempt));
        old
    };
    let saved = f.results();
    assert_eq!(saved, [expected]);
    let disk = SessionIndex::load(f.root.path()).unwrap();
    assert_eq!(
        disk.get(&first.work_id).unwrap().submission_outcomes[SECOND.sub],
        SubmissionOutcome::Completed
    );
    f.finish(&revised, SECOND);
    let f = f.reopen();
    assert_eq!(f.results(), saved);
    assert!(!f.replies().contains("旧汇总"));
}

#[test]
fn sc03c_late_worker_text_cannot_cover_a_current_answer() {
    check_worker_turn(true);
}

#[test]
fn sc03c_old_worker_text_alone_cannot_replace_the_saved_result() {
    check_worker_turn(false);
}

fn check_announcement_turn(has_current: bool) {
    let f = Fixture::new();
    let pair = committed_pair(&f);
    let answers = [(FRESH, Some("new")), (DRAFT, Some("old"))];
    let replies = if has_current {
        &answers[..]
    } else {
        &answers[1..]
    };
    f.announce_turns(&pair, REPORT, Some("new"), Some("home"), replies, false);
    let saved = f.results();
    if has_current {
        assert_eq!(
            saved
                .iter()
                .filter(|r| r.summary_body.as_deref() == Some(FRESH))
                .count(),
            1
        );
    } else {
        assert_eq!(saved, pair);
        check_visible_pair(&f);
    }
    let f = f.reopen();
    assert_eq!(f.results(), saved);
    let replies = f.replies();
    assert!(!replies.contains(DRAFT));
    assert_eq!(replies.matches(FRESH).count(), usize::from(has_current));
}

#[test]
fn sc03c_late_report_text_cannot_cover_a_current_announcement() {
    check_announcement_turn(true);
}

#[test]
fn sc03c_old_report_text_alone_cannot_replace_original_replies() {
    check_announcement_turn(false);
}
