//! Exercise the journal, actual Worker prompt, and dependency commit checks.

use std::time::Duration;

use super::PredecessorReadiness::{Invalid, Ready, Waiting};
use super::*;
use crate::artifact_store::PrepareArtifact;
use crate::handle::router::{DispatchWorkRequest, DispatchWorkResult};
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, wait_until,
};
use crate::handle::{
    AgentHandle, ContentBlock, Message, MessageSource, ReceiptState, Role,
    SessionOrigin, SubmissionOutcome, TurnState, now_ms,
};

struct Fixture {
    handle: AgentHandle,
    router: String,
    queue: AcceptanceQueue,
    server: RouterMockServer,
    root: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self::with_reply("Finished the local summary")
    }

    fn with_reply(reply: &'static str) -> Self {
        let root = tempfile::tempdir().unwrap();
        let server = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(move |_, _| MockReply::Text(reply.into())),
        );
        let handle =
            AgentHandle::with_config(root.path().into(), server.config());
        handle.set_autonomous_drain(false);
        let router = handle.create_router_session().unwrap();
        let queue = AcceptanceQueue::new(root.path());
        Self {
            handle,
            router,
            queue,
            server,
            root,
        }
    }

    fn engine(&self) -> Arc<Engine> {
        lock(&self.handle.inner.engine).clone().unwrap()
    }

    fn reopen(self) -> Self {
        drop(self.handle);
        let handle = AgentHandle::with_config(
            self.root.path().into(),
            self.server.config(),
        );
        handle.set_autonomous_drain(false);
        Self { handle, ..self }
    }

    fn dispatch(
        &self,
        brief: &str,
        target: Option<&str>,
        dependency: Option<WorkDependencySpec>,
    ) -> DispatchWorkResult {
        self.handle
            .inner
            .dispatch_work_from_router(
                &self.router,
                DispatchWorkRequest {
                    brief: brief.into(),
                    request_id: Some(brief.into()),
                    target_work_id: target.map(str::to_owned),
                    dependency,
                    ..Default::default()
                },
            )
            .unwrap()
    }

    fn receipt(&self, id: &str) -> AcceptedMessage {
        self.queue.get(id).unwrap().unwrap()
    }

    fn run(&self, work: &DispatchWorkResult) {
        let Some(run) = self.handle.run_accepted_once().unwrap() else {
            let receipt = self.receipt(&work.receipt_id);
            panic!(
                "receipt={} attempts={} dead={} last_error={:?} session_hint={:?} target={:?} submission={:?} worker_requests={}",
                receipt.id,
                receipt.attempts,
                receipt.dead,
                receipt.last_error,
                receipt.session_hint,
                receipt.target_session_id,
                receipt.submission_id,
                self.server.recorded().len()
            );
        };
        assert_eq!(run.receipt_id, work.receipt_id);
        assert_eq!(run.session_id, work.work_id);
        wait_until(
            Duration::from_secs(6),
            || !self.handle.session_status(&run.session_id).is_busy(),
            "Worker completed its turn",
        );
        let submission = format!("submission-{:032x}", run.submission);
        let record = self.engine().session(&work.work_id).unwrap();
        assert_eq!(
            record.submission_outcomes.get(&submission),
            Some(&SubmissionOutcome::Completed),
            "status={:?} requests={}",
            record.status,
            self.server.recorded().len()
        );
        // Manual queue pumping owns settlement after the turn finishes.
        assert!(!self.handle.finish_accepted(true).unwrap());
        assert_eq!(
            self.handle.receipt_state(&work.receipt_id),
            Some(ReceiptState::Completed)
        );
        assert!(!self.handle.has_active_claim());
        let settled = self.receipt(&work.receipt_id);
        assert_eq!(settled.target_session_id.as_ref(), Some(&work.work_id));
        assert_eq!(settled.submission_id.as_ref(), Some(&submission));
        let attribution = &record.submission_attributions[&submission];
        assert_eq!(attribution.receipt_id.as_ref(), Some(&work.receipt_id));
        assert_eq!(attribution.attempt_id.as_ref(), Some(&run.attempt_id));
    }

    fn source(&self, id: &str) -> SessionRecord {
        let mut record = SessionRecord {
            id: id.into(),
            root_session_id: Some(self.router.clone()),
            role: SessionRole::Worker,
            origin: SessionOrigin::Home,
            status: TurnState::Completed,
            ..Default::default()
        };
        add_answer(&mut record, 1, "FIRST_ONLY");
        record
    }

    fn check(
        &self,
        spec: &WorkDependencySpec,
        bound: Option<u32>,
    ) -> PredecessorReadiness {
        evaluate_predecessor(
            &self.engine(),
            &self.handle.inner.state,
            &self.queue,
            self.handle.inner.state.artifact_store.get(),
            spec,
            bound,
        )
    }

    fn prepare(&self, worker: &str, sub: &str, name: &str) -> DeliveryCommit {
        let path = format!("{name}.md");
        flowy_core::fs::write(self.root.path().join(&path), name).unwrap();
        let artifact = self
            .handle
            .artifact_store()
            .unwrap()
            .prepare(PrepareArtifact {
                source_root: self.root.path().into(),
                relative_path: path.clone(),
                source_relative_path: path,
                conversation_import: false,
                session_id: worker.into(),
                submission_id: sub.into(),
                tool_call_id: format!("publish-{name}"),
                delivery_key: name.into(),
                display_name: None,
                origin: SessionOrigin::Home,
            })
            .unwrap();
        DeliveryCommit {
            session_id: worker.into(),
            submission_id: sub.into(),
            artifact_ids: vec![artifact.artifact_id],
            completed_successfully: true,
            committed_at_ms: now_ms(),
            origin: SessionOrigin::Home,
            origin_title_snapshot: "Report".into(),
            dependency: None,
        }
    }
}

fn add_answer(record: &mut SessionRecord, version: u32, body: &str) {
    let sub = format!("submission-{version:032x}");
    record.submission_revisions.insert(sub.clone(), version);
    record
        .submission_outcomes
        .insert(sub.clone(), SubmissionOutcome::Completed);
    for (id, role, source, text) in [
        (sub, Role::User, MessageSource::User, "Summarize the source"),
        (
            format!("answer-{version}"),
            Role::Assistant,
            MessageSource::Model {
                provider: "fixture".into(),
                model: "fixture".into(),
            },
            body,
        ),
    ] {
        record.messages.push(Message {
            id,
            role,
            source,
            content: vec![ContentBlock::text(text)],
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
    }
}

fn current(id: &str) -> WorkDependencySpec {
    WorkDependencySpec {
        depends_on_work_id: id.into(),
        mode: DependencyMode::CurrentValid,
        pinned_version: None,
    }
}

fn pin(version: u32) -> WorkDependencySpec {
    WorkDependencySpec {
        mode: DependencyMode::PinnedVersion,
        pinned_version: Some(version),
        ..current("source")
    }
}

#[test]
fn only_the_dependent_continuation_fails_on_first_claim() {
    check_dependent_continuation(false);
}

#[test]
fn only_the_dependent_continuation_fails_after_retry_and_restart() {
    check_dependent_continuation(true);
}

fn check_dependent_continuation(retry_and_restart: bool) {
    let f = Fixture::new();
    let mut failed = f.source("failed");
    failed.status = TurnState::Error {
        message: "unavailable".into(),
    };
    failed.submission_outcomes.clear();
    f.engine().insert_session(failed).unwrap();
    let original = f.dispatch("Summarize local notes", None, None);
    let id = &original.receipt_id;
    if retry_and_restart {
        f.queue
            .take(id, "retry", now_ms(), 60_000)
            .unwrap()
            .unwrap();
        assert!(f.queue.release(id, "retry", now_ms(), 0).unwrap());
    }
    let before = f.receipt(id);
    let later = f.dispatch(
        "Add external figures",
        Some(&original.work_id),
        Some(current("failed")),
    );
    assert_eq!(original.work_id, later.work_id);
    assert_eq!(before.dependency, None);
    let f = if retry_and_restart { f.reopen() } else { f };
    assert_eq!(f.receipt(id), before);
    f.run(&original);
    let completed = f.receipt(id);
    assert_eq!(completed.attempts, if retry_and_restart { 2 } else { 1 });
    assert!(!completed.dead && completed.last_error.is_none());
    assert_eq!(f.receipt(&later.receipt_id).attempts, 0);
    assert!(f.handle.run_accepted_once().unwrap().is_none());
    let blocked = f.receipt(&later.receipt_id);
    assert!(blocked.dead && blocked.submission_id.is_none());
    assert_eq!(blocked.attempts, 1);
    assert_eq!(
        blocked.last_error.as_deref(),
        Some("DEPENDENCY_PREDECESSOR_FAILED_OR_CANCELLED")
    );
    assert_eq!(f.queue.pending().unwrap(), Vec::<AcceptedMessage>::new());
    let requests = f.server.recorded();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].last_user.contains("Summarize local notes"));
}

#[test]
fn only_the_bound_worker_prompt_gets_the_predecessor() {
    let f = Fixture::new();
    f.engine().insert_session(f.source("source")).unwrap();
    let original = f.dispatch("Summarize local notes", None, None);
    let later = f.dispatch(
        "Include the other report",
        Some(&original.work_id),
        Some(current("source")),
    );
    f.run(&original);
    f.run(&later);
    let requests = f.server.recorded();
    assert_eq!(requests.len(), 2);
    let first = requests[0]
        .dynamic_context_tail
        .as_deref()
        .unwrap_or_default();
    let second = requests[1].dynamic_context_tail.as_deref().unwrap();
    assert!(
        !first.contains("[DependencyContext]") && !first.contains("FIRST_ONLY"),
        "{first}"
    );
    assert!(
        second.contains("bound_version: v1") && second.contains("FIRST_ONLY"),
        "{second}"
    );
}

#[test]
fn explicit_and_legacy_receipts_keep_their_own_dependency_rules() {
    let f = Fixture::new();
    for id in ["one", "two"] {
        f.engine().insert_session(f.source(id)).unwrap();
    }
    let first = f.dispatch("Use first report", None, Some(current("one")));
    let worker = &first.work_id;
    let plain = f.dispatch("Independent continuation", Some(worker), None);
    let last =
        f.dispatch("Use second report", Some(worker), Some(current("two")));
    let legacy = f
        .queue
        .accept_strict(worker, "Old receipt", None, now_ms())
        .unwrap();
    let f = f.reopen();
    for (id, expected) in [
        (&first.receipt_id, Some(current("one"))),
        (&last.receipt_id, Some(current("two"))),
        (&legacy.id, Some(current("two"))),
        (&plain.receipt_id, None),
    ] {
        assert_eq!(
            effective_receipt_dependency(&f.engine(), &f.receipt(id)),
            expected,
            "{id}"
        );
    }
}

#[test]
fn revisions_inherit_the_predecessor_before_later_dispatches() {
    check_revision_dependency(true, false, Some(current("one")));
    check_revision_dependency(false, false, Some(current("one")));
    check_revision_dependency(false, true, None);
    check_revision_dependency(true, true, None);
    check_revision_dependency(false, true, Some(current("two")));
    check_revision_dependency(true, true, Some(current("two")));
}

fn check_revision_dependency(
    interrupted: bool,
    continuation: bool,
    expected: Option<WorkDependencySpec>,
) {
    let f = Fixture::new();
    for id in ["one", "two", "three"] {
        f.engine().insert_session(f.source(id)).unwrap();
    }
    let first = f.dispatch("Use first report", None, Some(current("one")));
    let worker = &first.work_id;
    let next = continuation.then(|| {
        let next =
            f.dispatch("Continue report", Some(worker), expected.clone());
        assert_eq!(f.receipt(&next.receipt_id).dependency, expected);
        next.receipt_id
    });
    if interrupted {
        f.handle
            .set_before_revise_enqueue_hook(Some(Arc::new(|_, _| {
                Err("interrupted")
            })));
    }
    let revision =
        f.handle
            .revise_work(&f.router, worker, "Correct report", "rev");
    assert_eq!(revision.is_err(), interrupted);
    let registered = f.engine().session(worker).unwrap();
    let f = f.reopen();
    let revised = f
        .queue
        .pending()
        .unwrap()
        .into_iter()
        .find(|r| r.expected_task_version == Some(2))
        .unwrap();
    let third =
        f.dispatch("Use third report", Some(worker), Some(current("three")));
    assert_eq!(
        effective_receipt_dependency(&f.engine(), &revised),
        expected,
        "interrupted={interrupted}, continuation={continuation}, registered={:?}",
        revised.dependency
    );
    assert_eq!(revised.dependency, expected);

    if interrupted {
        // Replay a continuation accepted after registration but before recovery.
        let pending = registered.revision_ledger.last().unwrap();
        assert!(pending.receipt_id.is_none());
        let mut journal = f.queue.all().unwrap();
        journal.retain(|r| r.id != revised.id);
        let later = journal.last_mut().unwrap();
        assert_eq!(later.id, third.receipt_id);
        later.created_at_ms = pending.created_at_ms + 1;
        assert_eq!(
            revision_source_dependency(&registered, pending, &journal),
            expected
        );

        // A live, unversioned continuation in the same millisecond could
        // have arrived on either side of registration.
        journal.last_mut().unwrap().created_at_ms = pending.created_at_ms;
        assert_eq!(
            revision_source_dependency(&registered, pending, &journal),
            None,
            "unproven order for same-millisecond continuation"
        );

        // A recovered revision receipt may itself have been enqueued later.
        let recovered = f.engine().session(worker).unwrap();
        let correction = recovered.revision_ledger.last().unwrap();
        assert_eq!(correction.receipt_id.as_ref(), Some(&revised.id));
        journal.push(AcceptedMessage {
            dependency: None,
            ..revised
        });
        assert_eq!(
            revision_source_dependency(&recovered, correction, &journal),
            None
        );
        // Drop the recovered receipt and the live continuation.
        journal.truncate(journal.len() - 2);
        let source = journal.last_mut().unwrap();
        assert!(source.cancelled);
        source.created_at_ms = pending.created_at_ms;
        assert_eq!(
            revision_source_dependency(&registered, pending, &journal),
            expected
        );

        if let Some(next) = next {
            // Compaction may retain the initial dispatch but drop the continuation.
            journal.retain(|r| r.id != next);
            assert_eq!(
                revision_source_dependency(&registered, pending, &journal),
                None
            );
        }
    }
}

#[test]
fn recovery_requires_the_exact_independent_receipt() {
    let f = Fixture::new();
    f.engine().insert_session(f.source("source")).unwrap();
    let first = f.dispatch("Prepare report", None, None);
    let worker = &first.work_id;
    let id = &first.receipt_id;
    let sub = "submission-first";
    f.queue.take(id, "run", now_ms(), 60_000).unwrap().unwrap();
    assert!(f.queue.bind(id, "run", worker, sub, now_ms()).unwrap());
    f.dispatch("Include other data", Some(worker), Some(current("source")));
    let mut record = f.engine().session(worker).unwrap();
    let store = f.handle.artifact_store().unwrap();
    let recover = |record: &SessionRecord| {
        recover_session_deliveries(
            &f.engine(),
            &f.handle.inner.state,
            &store,
            record,
            None,
        )
    };
    record.delivery_commits.push(f.prepare(
        worker,
        "submission-unknown",
        "unknown",
    ));
    assert!(recover(&record).is_err());
    assert!(
        !store
            .has_delivery_marker(worker, "submission-unknown")
            .unwrap()
    );
    record.delivery_commits = vec![f.prepare(worker, sub, "first")];
    recover(&record).unwrap();
    recover(&record).unwrap();
    assert!(store.has_delivery_marker(worker, sub).unwrap());
}

#[test]
fn cancelled_revision_never_borrows_the_previous_or_next_answer() {
    let f = Fixture::new();
    let engine = f.engine();
    engine.insert_session(f.source("source")).unwrap();
    assert!(matches!(f.check(&pin(2), None), Invalid(_)));
    assert_eq!(
        engine
            .register_work_correction(
                "source",
                "r2",
                "Revise",
                None,
                "v2",
                now_ms()
            )
            .unwrap(),
        2
    );
    let current = current("source");
    assert_eq!(f.check(&pin(2), None), Waiting);
    assert_eq!(f.check(&current, None), Waiting);
    let pending = f.dispatch("Wait for revision", None, Some(pin(2)));
    assert!(f.handle.run_accepted_once().unwrap().is_none());
    assert_eq!(f.receipt(&pending.receipt_id).attempts, 0);
    engine.cancel_work_correction("source", "r2").unwrap();
    let before = [
        f.check(&pin(2), None),
        f.check(&current, None),
        f.check(&current, Some(2)),
    ];
    let mut latest = engine.session("source").unwrap();
    add_answer(&mut latest, 3, "LATEST_ONLY");
    engine.insert_session(latest).unwrap();
    let after = f.check(&pin(2), None);
    assert!(
        before
            .iter()
            .chain([&after])
            .all(|r| matches!(r, Invalid(_))),
        "{before:?} {after:?}"
    );
    assert!(f.handle.run_accepted_once().unwrap().is_none());
    assert!(f.handle.run_accepted_once().unwrap().is_none());
    let rejected = f.receipt(&pending.receipt_id);
    assert!(rejected.dead && rejected.last_error.is_some());
    assert_eq!(rejected.attempts, 1);
    assert!(f.server.recorded().is_empty());
}

#[test]
fn a_skipped_or_failed_submission_is_not_version_evidence() {
    let f = Fixture::new();
    let mut record = f.source("source");
    add_answer(&mut record, 3, "FAILED_ONLY");
    let sub = format!("submission-{:032x}", 3);
    for outcome in [
        None,
        Some(SubmissionOutcome::Aborted),
        Some(SubmissionOutcome::Failed {
            message: "failed".into(),
        }),
    ] {
        record.submission_outcomes.remove(&sub);
        if let Some(outcome) = outcome {
            record.submission_outcomes.insert(sub.clone(), outcome);
        }
        f.engine().insert_session(record.clone()).unwrap();
        for spec in [pin(2), pin(3), pin(4), current("source")] {
            let result = f.check(&spec, None);
            assert!(matches!(result, Invalid(_)), "{spec:?}: {result:?}");
        }
    }
}

#[test]
fn valid_versions_keep_their_own_summary_and_artifacts() {
    let f = Fixture::new();
    let mut record = f.source("source");
    add_answer(&mut record, 3, "LATEST_ONLY");
    for version in [1, 3] {
        let commit = f.prepare(
            "source",
            &format!("submission-{version:032x}"),
            &format!("report{version}"),
        );
        f.handle
            .artifact_store()
            .unwrap()
            .commit_prepared(&commit)
            .unwrap();
        record.delivery_commits.push(commit);
    }
    f.engine().insert_session(record).unwrap();
    for (spec, version, summary) in [
        (pin(1), 1, "FIRST_ONLY"),
        (pin(3), 3, "LATEST_ONLY"),
        (current("source"), 3, "LATEST_ONLY"),
    ] {
        let checked = f.check(&spec, None);
        let Ready(context) = &checked else {
            panic!("unexpected {checked:?}")
        };
        assert_eq!(context.bound_version, version);
        assert_eq!(context.summary_excerpt.as_deref(), Some(summary));
        assert_eq!(context.deliverables.len(), 1);
        let file = format!("report{version}.md");
        assert_eq!(context.deliverables[0].display_name, file);
        let prompt = context.prompt_block();
        assert!(prompt.contains(&format!("bound_version: v{version}")));
        assert!(prompt.contains(summary) && prompt.contains(&file));
        assert_eq!(f.check(&spec, Some(version)), checked);
    }
    assert!(matches!(f.check(&current("source"), Some(1)), Invalid(_)));
    assert!(matches!(f.check(&pin(2), None), Invalid(_)));
}

#[test]
fn sc03c_confirmed_worker_choice_delivers_only_the_resumed_submission() {
    assert_eq!(resume_card(None, false, false), Ok(None));
    assert_eq!(
        resume_card_reply(
            None,
            false,
            false,
            "Finished the local summary\n缺项：区域汇总"
        ),
        Ok(None)
    );
}

#[test]
fn card_resume_uses_only_the_original_receipt_dependency() {
    let independent = resume_card(None, true, false);
    let bound = resume_card(Some(current("source")), true, false);
    let expired = resume_card(Some(current("source")), false, true);
    let replaced = resume_card(Some(current("source")), true, true);
    assert!(
        matches!(independent, Ok(None))
            && matches!(&bound, Ok(Some(id)) if id == "source")
            && expired.is_err()
            && replaced.is_err(),
        "resumed predecessor: independent={independent:?}, bound={bound:?}, expired={expired:?}, expired with later dispatch={replaced:?}"
    );
}

fn resume_card(
    dependency: Option<WorkDependencySpec>,
    append: bool,
    expire: bool,
) -> Result<Option<String>, &'static str> {
    resume_card_reply(dependency, append, expire, "Finished the local summary")
}

fn resume_card_reply(
    dependency: Option<WorkDependencySpec>,
    append: bool,
    expire: bool,
    answer: &'static str,
) -> Result<Option<String>, &'static str> {
    use crate::handle::{CardAction, CardActionOutcome, CardSelection};
    use flowy_agent_core::{PendingCard, RequiredDeliverable, WorkContract};

    let f = Fixture::with_reply(answer);
    let engine = f.engine();
    for id in ["source", "later"] {
        engine.insert_session(f.source(id)).unwrap();
    }
    let origin = "submission-00000000000000000000000000000abc";
    let brief = "把刚才那份的报价改成 32 万元。";
    let mut router = engine.session(&f.router).unwrap();
    router.messages.push(Message {
        id: origin.into(),
        role: Role::User,
        source: MessageSource::User,
        content: vec![ContentBlock::text(brief)],
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    engine.insert_session(router).unwrap();
    let original = f
        .handle
        .inner
        .dispatch_work_from_router(
            &f.router,
            DispatchWorkRequest {
                brief: brief.into(),
                request_id: Some(brief.into()),
                caller_submission_id: Some(origin.into()),
                dependency,
                ..Default::default()
            },
        )
        .unwrap();
    let worker = &original.work_id;
    // A prior contract with two writable files makes the first claim park
    // a real disambiguation card before it sends any HTTP request.
    let mut record = engine.session(worker).unwrap();
    record.work_contract = Some(WorkContract {
        revision: 1,
        required_items: ["sales.xlsx", "detail.xlsx"]
            .map(|name| RequiredDeliverable {
                filename: Some(name.into()),
                extension: "xlsx".into(),
            })
            .into(),
        ..Default::default()
    });
    engine.insert_session(record).unwrap();
    let run = f.handle.run_accepted_once().unwrap().unwrap();
    assert_eq!(run.receipt_id, original.receipt_id);
    let parked = engine.session(worker).unwrap();
    let [
        PendingCard::Disambiguation {
            card_id,
            options,
            dispatch_receipt_id,
            ..
        },
    ] = parked.pending_cards.as_slice()
    else {
        panic!("expected a parked card, got {:?}", parked.pending_cards);
    };
    assert_eq!(dispatch_receipt_id.as_ref(), Some(&original.receipt_id));
    assert!(f.receipt(&original.receipt_id).completed_at_ms.is_some());
    assert!(f.server.recorded().is_empty());
    let later = append.then(|| {
        f.dispatch(
            "Include another report",
            Some(worker),
            Some(current("later")),
        )
    });
    if expire {
        engine.remove_session("source").unwrap();
    }
    let result = f.handle.apply_card_action(CardAction::ResolveCard {
        session_id: worker.clone(),
        card_id: card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![options[0].object_id.clone()],
        },
    });
    if let Some(later) = later {
        assert_eq!(f.receipt(&later.receipt_id).attempts, 0);
    }
    if let Err(error) = result {
        assert!(f.server.recorded().is_empty());
        let restored = engine.session(worker).unwrap();
        assert_eq!(restored.status, TurnState::WaitingForUser);
        assert!(
            restored
                .pending_cards
                .iter()
                .any(|c| c.card_id() == card_id)
        );
        return Err(error);
    }
    assert!(matches!(
        result,
        Ok(CardActionOutcome::CardResolved { resumed: true, .. })
    ));
    wait_until(
        Duration::from_secs(6),
        || !f.handle.session_status(worker).is_busy(),
        "resumed worker settled",
    );
    let requests = f.server.recorded();
    assert_eq!(requests.len(), 1);
    let resumed = engine.session(worker).unwrap();
    let message = resumed
        .messages
        .iter()
        .rfind(|m| m.role == Role::User)
        .unwrap();
    assert_eq!(
        message.dispatch_receipt_id.as_ref(),
        Some(&original.receipt_id)
    );
    let tail = requests[0]
        .dynamic_context_tail
        .as_deref()
        .unwrap_or_default();
    let predecessor = tail
        .lines()
        .find_map(|line| line.strip_prefix("depends_on_work_id: "));
    assert_eq!(tail.contains("[DependencyContext]"), predecessor.is_some());
    if predecessor.is_some() {
        assert!(
            tail.contains("bound_version: v1") && tail.contains("FIRST_ONLY"),
            "{tail}"
        );
    }
    if !append {
        let receipt = f.receipt(&original.receipt_id);
        let results = engine.session(&f.router).unwrap().question_results;
        let sub = &message.id;
        let attr = &resumed.submission_attributions[sub];
        assert_eq!(attr.dispatch_identity, Some(format!("resume:{card_id}")));
        assert!(resumed.consumed_card_resolutions.contains(card_id));
        assert_eq!(results.len(), 1, "saved={results:?}");
        let result = &results[0];
        assert_eq!(result.submission_id.as_ref(), Some(sub));
        assert_ne!(result.submission_id, receipt.submission_id);
        assert_eq!(result.receipt_id.as_ref(), Some(&original.receipt_id));
        assert_eq!(result.origin_message_id.as_deref(), Some(origin));
        assert!(result.attempt_id.is_none());
        assert_eq!(result.contract_revision, resumed.current_task_version());
        assert!(matches!(
            resumed.submission_outcomes[sub],
            SubmissionOutcome::Partial { .. }
        ));
        let reports_gap = answer.contains("区域汇总");
        let mut missing = vec!["sales.xlsx", "detail.xlsx"];
        if reports_gap {
            missing.insert(0, "区域汇总");
        }
        assert_eq!(result.missing_items, missing);
        assert_eq!(result.body, answer);
        let check_gaps = |f: &Fixture, confirmed| {
            let child = f
                .handle
                .child_works(&f.router)
                .into_iter()
                .find(|child| child.work_id == *worker)
                .unwrap();
            let mut actual = child.missing_items;
            actual.sort();
            let mut expected = vec!["detail.xlsx", "sales.xlsx"];
            if confirmed && reports_gap {
                expected.push("区域汇总");
            }
            assert_eq!(actual, expected);
        };
        check_gaps(&f, true);
        assert!(result.delivered_to_chat && !result.is_error);
        // Neither the old lease nor the card id alone can authenticate a reply.
        let replay = |attempt| {
            crate::handle::work_events::commit_worker_question_result(
                &engine,
                &f.handle.inner.state,
                crate::handle::work_events::CommitResultInput {
                    router_id: &f.router,
                    worker_id: worker,
                    receipt_id: Some(&receipt.id),
                    submission_id: Some(sub),
                    attempt_id: attempt,
                    is_error: false,
                    error_body: None,
                },
            )
            .unwrap()
        };
        assert!(replay(None).is_some());
        assert!(replay(receipt.last_attempt_id.as_deref()).is_none());
        let mut unconfirmed = resumed.clone();
        unconfirmed.consumed_card_resolutions.remove(card_id);
        engine.insert_session(unconfirmed).unwrap();
        check_gaps(&f, false);
        assert!(replay(None).is_none());
        engine.insert_session(resumed.clone()).unwrap();
        drop(engine);
        let f = f.reopen();
        check_gaps(&f, true);
        assert_eq!(
            f.engine().session(&f.router).unwrap().question_results,
            results
        );
        assert_eq!(f.server.recorded().len(), 1);
    }
    Ok(predecessor.map(str::to_owned))
}

#[test]
fn prefiltered_dependency_gate_preserves_cancelled_and_completed_history_under_noise()
 {
    let f = Fixture::new();
    f.engine().insert_session(f.source("source")).unwrap();
    for i in 0..30_u64 {
        let noise = f.queue.accept(None, "cancelled history", 1 + i).unwrap();
        assert!(f.queue.cancel(&noise.id, 1 + i).unwrap());
    }

    // 1. Completed predecessor v1 is Ready, then a cancelled receipt on `source`
    //    must still fail CurrentValid while PinnedVersion v1 remains Ready.
    assert!(matches!(f.check(&current("source"), None), Ready(_)));
    assert!(matches!(f.check(&pin(1), None), Ready(_)));
    let cancelled_pred = f
        .queue
        .accept_strict_with_origin(
            "source",
            "cancelled source step",
            Some("req-cancel-src"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(f.router.clone()),
                ..flowy_agent_core::DispatchOrigin::default()
            },
            now_ms(),
        )
        .unwrap();
    assert!(f.queue.cancel(&cancelled_pred.id, now_ms()).unwrap());
    assert_eq!(
        f.check(&current("source"), None),
        Invalid("DEPENDENCY_PREDECESSOR_FAILED_OR_CANCELLED".to_owned())
    );
    assert!(matches!(f.check(&pin(1), None), Ready(_)));

    // 2. Revision inherits dependency from its cancelled predecessor receipt
    //    via `effective_receipt_dependency` even with cancelled noise present.
    let first = f.dispatch("Use pinned source", None, Some(pin(1)));
    f.handle
        .revise_work(&f.router, &first.work_id, "Revise pinned source", "rev-n")
        .unwrap();
    let revised = f
        .queue
        .pending()
        .unwrap()
        .into_iter()
        .find(|r| {
            r.session_hint.as_deref() == Some(first.work_id.as_str())
                && r.expected_task_version == Some(2)
        })
        .unwrap();
    let mut probe = revised;
    probe.dependency = None;
    assert_eq!(
        effective_receipt_dependency(&f.engine(), &probe),
        Some(pin(1))
    );

    // 3. `recover_session_deliveries` keeps completed receipts and rejects unknown submissions.
    let indep = f.dispatch("Independent completed", None, None);
    let worker = &indep.work_id;
    let sub = "submission-completed-indep";
    f.queue
        .take(&indep.receipt_id, "run-indep", now_ms(), 60_000)
        .unwrap()
        .unwrap();
    assert!(
        f.queue
            .bind(&indep.receipt_id, "run-indep", worker, sub, now_ms())
            .unwrap()
    );
    assert!(
        f.queue
            .complete(&indep.receipt_id, "run-indep", now_ms())
            .unwrap()
    );
    f.dispatch("Dependent follow-up", Some(worker), Some(pin(1)));
    let mut record = f.engine().session(worker).unwrap();
    let store = f.handle.artifact_store().unwrap();
    record.delivery_commits =
        vec![f.prepare(worker, "submission-unknown", "unknown")];
    assert!(
        recover_session_deliveries(
            &f.engine(),
            &f.handle.inner.state,
            &store,
            &record,
            None,
        )
        .is_err()
    );
    record.delivery_commits = vec![f.prepare(worker, sub, "done")];
    recover_session_deliveries(
        &f.engine(),
        &f.handle.inner.state,
        &store,
        &record,
        None,
    )
    .unwrap();
    assert!(store.has_delivery_marker(worker, sub).unwrap());
}
