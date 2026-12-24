//! Exercise the two dependency checks against an isolated queue and artifact store.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use flowy_agent_core::{
    AcceptanceQueue, ArtifactReceipt, ContentBlock, DeliveryCommit,
    DeliveryCommitter, DependencyMode, Engine, Message, MessageSource,
    ReceiptState, Role, SessionOrigin, SubmissionOutcome, TurnState,
    WorkDependencySpec,
};
use flowy_agent_store::{
    IntakeClaimOutcome, IntakeClaimRequest, ReceiptId, SessionId, StoreError,
    WorkQueueStatus, WorkSlotId,
};
use flowy_core::fs;
use tempfile::TempDir;

use super::{
    DependencyContext, DependencyValidatingCommitter,
    PredecessorReadiness::{self, Invalid, Ready, Waiting},
    evaluate_predecessor, recover_session_deliveries,
};
use crate::artifact_store::{ArtifactStore, PrepareArtifact};
use crate::handle::{
    AgentHandle, ChildWorkState, DispatchWorkResult, LlmConfig, lock, now_ms,
    observer, queue, router::DispatchWorkRequest, submit,
};

const SALES: &str = "sales.xlsx";
const DETAIL: &str = "detail.xlsx";
const SOURCE: &str = "submission-source";
const OUTPUT: &str = "submission-comparison";

fn open(root: &Path) -> AgentHandle {
    let handle = AgentHandle::with_config(
        root.to_path_buf(),
        LlmConfig {
            api_key: None,
            ..Default::default()
        },
    );
    handle.set_autonomous_drain(false);
    assert!(!lock(&handle.inner.config).uses_live());
    handle
}

fn commit_for(
    work: &str,
    submission: &str,
    ids: Vec<String>,
) -> DeliveryCommit {
    DeliveryCommit {
        session_id: work.into(),
        submission_id: submission.into(),
        artifact_ids: ids,
        completed_successfully: true,
        committed_at_ms: now_ms(),
        origin: SessionOrigin::Home,
        origin_title_snapshot: work.into(),
        dependency: None,
    }
}

struct Scenario {
    handle: AgentHandle,
    engine: Arc<Engine>,
    store: ArtifactStore,
    router: String,
    source: String,
    dependent: DispatchWorkResult,
    spec: WorkDependencySpec,
    root: TempDir,
}

impl Scenario {
    fn new(required: &[&str], published: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let handle = open(root.path());
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let store = handle.artifact_store().unwrap();
        let router = handle.create_router_session().unwrap();
        let dispatch = |req| {
            handle
                .inner
                .dispatch_work_from_router(&router, req)
                .unwrap()
        };
        let source = dispatch(DispatchWorkRequest {
            brief: "Prepare source data".into(),
            request_id: Some("prepare".into()),
            expected_files: required.iter().map(|s| (*s).to_owned()).collect(),
            ..Default::default()
        });
        let spec = WorkDependencySpec {
            depends_on_work_id: source.work_id.clone(),
            mode: DependencyMode::CurrentValid,
            pinned_version: None,
        };
        let dependent = dispatch(DispatchWorkRequest {
            brief: "Reconcile every required workbook in comparison.md".into(),
            request_id: Some("compare".into()),
            expected_files: vec!["comparison.md".into()],
            dependency: Some(spec.clone()),
            ..Default::default()
        });
        let case = Self {
            handle,
            engine,
            store,
            router,
            source: source.work_id,
            dependent,
            spec,
            root,
        };
        assert_eq!(case.evaluate(&case.spec, None), Waiting);
        case.settle_source(&source.receipt_id, published);
        case
    }

    fn prepare(&self, work: &str, sub: &str, file: &str) -> ArtifactReceipt {
        let root = self.engine.session(work).unwrap().workspace.unwrap().root;
        if Path::new(file)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xlsx"))
        {
            let mut book = rust_xlsxwriter::Workbook::new();
            book.add_worksheet().write_string(0, 0, sub).unwrap();
            book.save(root.join(file)).unwrap();
        } else {
            fs::write(root.join(file), b"comparison").unwrap();
        }
        self.store
            .prepare(PrepareArtifact {
                source_root: root,
                relative_path: file.into(),
                source_relative_path: file.into(),
                conversation_import: false,
                session_id: work.into(),
                submission_id: sub.into(),
                tool_call_id: format!("publish-{file}"),
                delivery_key: file.split('.').next().unwrap().into(),
                display_name: None,
                origin: SessionOrigin::Home,
            })
            .unwrap()
    }

    fn settle_source(&self, id: &str, published: &[&str]) {
        let state = &self.handle.inner.state;
        let mut record = self.engine.session(&self.source).unwrap();
        // Seed a crashed predecessor attempt in SQLite without occupying a live
        // in-process slot so `reconcile_committed_acceptances` settles both the
        // SQLite intake row and the acceptance receipt against durable disk evidence.
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX - 60_000);
        let attempt = state
            .work_pool
            .with_execution_lease(|store, lease| {
                let rid = ReceiptId::new(id)?;
                let sid = SessionId::new(&self.source)?;
                let IntakeClaimOutcome::Claimed(claimed) = store.claim_intake(
                    lease,
                    &IntakeClaimRequest {
                        receipt_id: rid.clone(),
                        submission_id: Some(SOURCE.to_owned()),
                        slot: Some(WorkSlotId::new(0)?),
                        session_id: Some(sid.clone()),
                        lease_until_ms: now.saturating_add(60_000),
                        now_ms: now,
                    },
                )?
                else {
                    return Err(StoreError::RouterTaskConflict);
                };
                let attempt =
                    claimed.attempt_id.ok_or(StoreError::RouterTaskConflict)?;
                store.bind_intake_execution(
                    lease, &rid, &attempt, &sid, SOURCE, now,
                )?;
                Ok(attempt.as_str().to_owned())
            })
            .unwrap();
        let queue = AcceptanceQueue::new(self.root.path().to_path_buf());
        let receipt =
            queue.take(id, &attempt, now_ms(), 60_000).unwrap().unwrap();
        assert!(
            queue
                .bind(id, &attempt, &self.source, SOURCE, now_ms())
                .unwrap()
        );
        let contract = crate::verify::BriefContract::from_brief_with_required(
            &receipt.text,
            &receipt.expected_deliverables,
        )
        .to_work_contract();
        let user = Message {
            id: SOURCE.into(),
            role: Role::User,
            source: MessageSource::User,
            content: vec![ContentBlock::text(receipt.text)],
            display_text: None,
            dispatch_receipt_id: Some(id.into()),
            turn_id: None,
            submission: None,
        };
        record.messages.push(user.clone());
        let mut ids = Vec::new();
        for file in published {
            let artifact = self.prepare(&self.source, SOURCE, file);
            ids.push(artifact.artifact_id.clone());
            record.messages.push(Message {
                id: format!("tool-{file}"),
                source: MessageSource::Tool {
                    tool: "publish_file".into(),
                },
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: artifact.tool_call_id.clone(),
                    content: vec![ContentBlock::text("staged")],
                    is_error: Some(false),
                    artifact: Some(Box::new(artifact)),
                }],
                dispatch_receipt_id: None,
                ..user.clone()
            });
        }
        if published.is_empty() {
            record.messages.push(Message {
                id: "answer".into(),
                role: Role::Assistant,
                source: MessageSource::Model {
                    provider: "local".into(),
                    model: "fixture".into(),
                },
                content: vec![ContentBlock::text("Text only source")],
                dispatch_receipt_id: None,
                ..user
            });
        }
        record.status = TurnState::Completed;
        record
            .submission_outcomes
            .insert(SOURCE.into(), SubmissionOutcome::Completed);
        self.engine.insert_session(record).unwrap();
        self.engine
            .set_session_work_contract(&self.source, contract, Some(SOURCE))
            .unwrap();
        if !ids.is_empty() {
            let commit = commit_for(&self.source, SOURCE, ids);
            self.engine.record_delivery_commit(&commit).unwrap();
            self.store.commit_prepared(&commit).unwrap();
        }
        let mut awaiting_result = BTreeSet::new();
        let events = queue::reconcile_committed_acceptances(
            state,
            &self.engine,
            &[],
            &mut awaiting_result,
        );
        assert!(awaiting_result.is_empty(), "{awaiting_result:?}");
        assert_eq!(events, [(id.to_owned(), ReceiptState::Completed)]);
        assert_eq!(
            state.work_pool.task_status_for_test(id),
            Some(WorkQueueStatus::Completed)
        );
        lock(&state.live).get_mut(&self.source).unwrap().status =
            observer::live_status(
                self.engine.session(&self.source).unwrap().status,
            );
    }

    fn specs(&self) -> [WorkDependencySpec; 2] {
        [
            self.spec.clone(),
            WorkDependencySpec {
                mode: DependencyMode::PinnedVersion,
                pinned_version: Some(1),
                ..self.spec.clone()
            },
        ]
    }

    fn evaluate(
        &self,
        spec: &WorkDependencySpec,
        bound: Option<u32>,
    ) -> PredecessorReadiness {
        evaluate_predecessor(
            &self.engine,
            &self.handle.inner.state,
            &AcceptanceQueue::new(self.root.path().to_path_buf()),
            Some(&self.store),
            spec,
            bound,
        )
    }

    fn ready(&self, spec: &WorkDependencySpec) -> DependencyContext {
        let result = self.evaluate(spec, None);
        let Ready(context) = result else {
            panic!("unexpected dependency decision: {result:?}");
        };
        assert_eq!(context.bound_version, 1);
        assert_eq!(&context.spec, spec);
        assert_eq!(self.evaluate(spec, Some(1)), Ready(context.clone()));
        context
    }

    fn assert_blocked(&self) {
        for spec in self.specs() {
            for bound in [None, Some(1)] {
                let result = self.evaluate(&spec, bound);
                assert!(
                    matches!(&result, Invalid(reason) if reason.starts_with("DEPENDENCY_")),
                    "{spec:?} {bound:?}: {result:?}"
                );
            }
        }
    }

    fn source_id(&self) -> String {
        self.engine.session(&self.source).unwrap().delivery_commits[0]
            .artifact_ids[0]
            .clone()
    }

    fn stage(&self, context: &DependencyContext) -> DeliveryCommit {
        let work = &self.dependent.work_id;
        let artifact = self.prepare(work, OUTPUT, "comparison.md");
        let mut commit = commit_for(work, OUTPUT, vec![artifact.artifact_id]);
        commit.dependency = self.committer(context).dependency();
        self.engine.record_delivery_commit(&commit).unwrap();
        self.assert_output(&commit, false);
        commit
    }

    fn committer(
        &self,
        context: &DependencyContext,
    ) -> DependencyValidatingCommitter {
        DependencyValidatingCommitter::new(
            self.store.clone(),
            Arc::clone(&self.engine),
            Arc::clone(&self.handle.inner.state),
            context,
        )
    }

    fn assert_output(&self, commit: &DeliveryCommit, visible: bool) {
        let record = self.engine.session(&self.dependent.work_id).unwrap();
        assert_eq!(
            record.delivery_commits.as_slice(),
            std::slice::from_ref(commit)
        );
        assert_eq!(
            self.store.has_delivery_marker(&record.id, OUTPUT).unwrap(),
            visible
        );
        let id = &commit.artifact_ids[0];
        assert_eq!(self.store.committed_ids().unwrap().contains(id), visible);
        if visible {
            assert_eq!(self.store.read_payload(id).unwrap(), b"comparison");
        } else {
            assert!(self.store.read_payload(id).is_err());
        }
    }

    fn assert_rejected(
        &self,
        ctx: &DependencyContext,
        commit: &DeliveryCommit,
    ) {
        let result = self
            .handle
            .inner
            .runtime
            .block_on(self.committer(ctx).commit(commit));
        self.assert_output(commit, false);
        assert!(
            matches!(&result, Err(reason) if reason.starts_with("DEPENDENCY_")),
            "{result:?}"
        );
    }

    fn reopen(mut self) -> Self {
        drop((self.handle, self.engine, self.store));
        self.handle = open(self.root.path());
        self.engine = lock(&self.handle.inner.engine).clone().unwrap();
        self.store = self.handle.artifact_store().unwrap();
        self
    }
}

#[test]
fn partial_workbooks_block_queue_and_prompt() {
    let case = Scenario::new(&[SALES, DETAIL], &[SALES]);
    let source = case.engine.session(&case.source).unwrap();
    assert!(submit::committed_partial_worker(&source, SOURCE));
    let board = case
        .handle
        .child_works(&case.router)
        .into_iter()
        .find(|child| child.work_id == case.source)
        .unwrap();
    assert_eq!(board.state, ChildWorkState::Partial);
    assert_eq!(board.missing_items, [DETAIL]);
    assert_eq!(board.delivered_artifact_ids, [case.source_id()]);
    case.assert_blocked();
    assert!(case.handle.run_accepted_once().unwrap().is_none());
    let receipt = case
        .handle
        .receipt_by_id(&case.dependent.receipt_id)
        .unwrap();
    assert!(receipt.dead);
    assert_eq!(receipt.attempts, 1);
    assert!(receipt.last_error.unwrap().starts_with("DEPENDENCY_"));
    assert_eq!(receipt.submission_id, None);
    assert!(case.handle.run_accepted_once().unwrap().is_none());
    let dependent = case.engine.session(&case.dependent.work_id).unwrap();
    assert_eq!(dependent.messages, Vec::<Message>::new());
    assert_eq!(dependent.delivery_commits, Vec::<DeliveryCommit>::new());
}

#[test]
fn duplicate_receipt_cannot_supply_missing_workbook() {
    let case = Scenario::new(&[SALES, DETAIL], &[SALES]);
    let mut record = case.engine.session(&case.source).unwrap();
    let mut replay = record.messages.last().unwrap().clone();
    replay.id = "tool-replay".into();
    record.messages.push(replay);
    record
        .delivery_commits
        .push(record.delivery_commits[0].clone());
    case.engine.insert_session(record).unwrap();
    case.assert_blocked();
}

#[test]
fn legacy_text_predecessor_needs_no_files() {
    let case = Scenario::new(&[], &[]);
    let mut record = case.engine.session(&case.source).unwrap();
    record.submission_revisions.clear();
    case.engine.insert_session(record).unwrap();
    for spec in case.specs() {
        let context = case.ready(&spec);
        assert_eq!(
            context.summary_excerpt.as_deref(),
            Some("Text only source")
        );
        assert!(
            context
                .prompt_block()
                .contains("predecessor_deliverables: (none)")
        );
    }
}

#[test]
fn partial_workbooks_cannot_commit_prepared_result() {
    let case = Scenario::new(&[SALES, DETAIL], &[SALES]);
    // Replay a v1 binding issued by a host that let the partial source through.
    let ctx = DependencyContext {
        spec: case.spec.clone(),
        bound_version: 1,
        deliverables: Vec::new(),
        summary_excerpt: None,
    };
    let commit = case.stage(&ctx);
    case.assert_rejected(&ctx, &commit);
    case.reopen().assert_output(&commit, false);
}

#[test]
fn complete_workbooks_commit_once() {
    let case = Scenario::new(&[SALES, DETAIL], &[SALES, DETAIL]);
    for spec in case.specs() {
        let context = case.ready(&spec);
        assert_eq!(context.deliverables.len(), 2);
        let prompt = context.prompt_block();
        assert!(prompt.contains("bound_version: v1"));
        assert!(prompt.contains(SALES) && prompt.contains(DETAIL));
    }
    let ctx = case.ready(&case.spec);
    let commit = case.stage(&ctx);
    for _ in 0..2 {
        case.engine.record_delivery_commit(&commit).unwrap();
        case.handle
            .inner
            .runtime
            .block_on(case.committer(&ctx).commit(&commit))
            .unwrap();
        case.assert_output(&commit, true);
    }
    assert_eq!(case.store.committed_ids().unwrap().len(), 3);
}

#[test]
fn trashed_workbook_blocks_dispatch() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let id = case.source_id();
    case.store.trash(&id).unwrap();
    assert!(
        case.store
            .get(&id)
            .unwrap()
            .unwrap()
            .preference
            .trashed_at_ms
            .is_some()
    );
    case.assert_blocked();
    assert!(case.handle.run_accepted_once().unwrap().is_none());
    assert_eq!(
        case.handle.receipt_state(&case.dependent.receipt_id),
        Some(ReceiptState::Dead)
    );
}

#[test]
fn trash_after_binding_blocks_commit_and_cold_recovery() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let ctx = case.ready(&case.spec);
    let id = case.source_id();
    assert_eq!(ctx.deliverables[0].artifact_id, id);
    let commit = case.stage(&ctx);
    case.store.trash(&id).unwrap();
    case.assert_rejected(&ctx, &commit);
    let case = case.reopen();
    case.assert_output(&commit, false);
    let record = case.engine.session(&case.dependent.work_id).unwrap();
    let error = recover_session_deliveries(
        &case.engine,
        &case.handle.inner.state,
        &case.store,
        &record,
        None,
    )
    .unwrap_err();
    assert!(error.to_string().starts_with("DEPENDENCY_"), "{error}");
    case.assert_output(&commit, false);
    case.store.restore_from_trash(&id).unwrap();
    assert_eq!(case.ready(&case.spec), ctx);
    recover_session_deliveries(
        &case.engine,
        &case.handle.inner.state,
        &case.store,
        &record,
        None,
    )
    .unwrap();
    case.assert_output(&commit, true);
}

#[test]
fn damaged_or_withdrawn_workbook_blocks_commit() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let ctx = case.ready(&case.spec);
    let commit = case.stage(&ctx);
    let id = case.source_id();
    case.store.trash(&id).unwrap();
    case.store.permanently_delete(&id).unwrap();
    assert!(case.store.read_payload(&id).is_err());
    case.assert_rejected(&ctx, &commit);
    case.assert_blocked();
}

#[test]
fn same_path_replacement_invalidates_bound_workbook() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let ctx = case.ready(&case.spec);
    let commit = case.stage(&ctx);
    let old = case.source_id();
    // A newer snapshot has been published, but does not belong to the bound submission.
    let replacement = case.prepare(&case.source, "newer", SALES);
    assert_ne!(replacement.artifact_id, old);
    case.store
        .commit_prepared(&commit_for(
            &case.source,
            "newer",
            vec![replacement.artifact_id],
        ))
        .unwrap();
    assert!(case.store.read_payload(&old).is_ok());
    assert!(
        !case.store.list().unwrap().iter().any(|r| r
            .manifest
            .receipt
            .artifact_id
            == old)
    );
    case.assert_rejected(&ctx, &commit);
    case.assert_blocked();
}

#[test]
fn restored_workbook_must_pass_integrity_check() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let ctx = case.ready(&case.spec);
    let commit = case.stage(&ctx);
    let id = case.source_id();
    let payload = case.store.root().join("items").join(&id).join("payload");
    let original = case.store.read_payload(&id).unwrap();
    let mut damaged = original.clone();
    damaged[0] ^= 1;
    case.store.trash(&id).unwrap();
    fs::write(&payload, damaged).unwrap();
    case.store.restore_from_trash(&id).unwrap();
    assert!(case.store.get(&id).unwrap().unwrap().available);
    assert!(case.store.read_payload(&id).is_err());
    case.assert_rejected(&ctx, &commit);
    case.assert_blocked();
    fs::write(payload, original).unwrap();
    assert_eq!(case.ready(&case.spec), ctx);
    case.handle
        .inner
        .runtime
        .block_on(case.committer(&ctx).commit(&commit))
        .unwrap();
    case.assert_output(&commit, true);
}

#[test]
fn committed_marker_survives_later_trash_and_recovery() {
    let case = Scenario::new(&[SALES], &[SALES]);
    let ctx = case.ready(&case.spec);
    let commit = case.stage(&ctx);
    case.handle
        .inner
        .runtime
        .block_on(case.committer(&ctx).commit(&commit))
        .unwrap();
    case.assert_output(&commit, true);
    case.store.trash(&case.source_id()).unwrap();
    let case = case.reopen();
    let record = case.engine.session(&case.dependent.work_id).unwrap();
    for _ in 0..2 {
        recover_session_deliveries(
            &case.engine,
            &case.handle.inner.state,
            &case.store,
            &record,
            None,
        )
        .unwrap();
        case.assert_output(&commit, true);
    }
}

#[test]
fn partial_non_file_gap_preserves_usable_text_and_complete_workbooks() {
    for files in [&[][..], &[SALES][..]] {
        let case = Scenario::new(files, files);
        let partial = SubmissionOutcome::Partial {
            missing: vec!["data_timestamp".into()],
        };
        case.engine
            .set_submission_outcome(&case.source, SOURCE, partial.clone())
            .unwrap();
        let record = case.engine.session(&case.source).unwrap();
        let required = record.work_contract.unwrap().required_items;
        assert_eq!(required.len(), files.len());
        for spec in case.specs() {
            let context = case.ready(&spec);
            assert_eq!(context.deliverables.len(), files.len());
            if files.is_empty() {
                assert_eq!(
                    context.summary_excerpt.as_deref(),
                    Some("Text only source")
                );
            } else {
                assert_eq!(required[0].filename.as_deref(), Some(SALES));
                assert_eq!(
                    context.deliverables[0].artifact_id,
                    case.source_id()
                );
                assert_eq!(context.deliverables[0].display_name, SALES);
            }
        }
        let source = case.engine.session(&case.source).unwrap();
        assert_eq!(source.submission_outcomes.get(SOURCE), Some(&partial));
    }
}

#[test]
fn pinned_workbooks_use_the_bound_contract_only() {
    let sales = &[SALES][..];
    let both = &[SALES, DETAIL][..];
    for (original, current) in [(sales, both), (both, sales)] {
        let case = Scenario::new(original, sales);
        let source = case.engine.session(&case.source).unwrap();
        let receipt_id = source
            .messages
            .iter()
            .find(|message| message.id == SOURCE)
            .and_then(|message| message.dispatch_receipt_id.as_deref())
            .unwrap();
        let receipt = case.handle.receipt_by_id(receipt_id).unwrap();
        assert_eq!(
            receipt.target_session_id.as_deref(),
            Some(case.source.as_str())
        );
        assert_eq!(receipt.submission_id.as_deref(), Some(SOURCE));
        assert_eq!(receipt.expected_task_version, Some(1));
        assert!(receipt.completed_at_ms.is_some());
        assert_eq!(
            receipt.expected_deliverables,
            source.work_contract.unwrap().required_items
        );
        assert_eq!(
            receipt
                .expected_deliverables
                .iter()
                .map(flowy_agent_core::RequiredDeliverable::label)
                .collect::<Vec<_>>(),
            original
        );
        assert_eq!(source.delivery_commits.len(), 1);
        assert_eq!(source.delivery_commits[0].submission_id, SOURCE);
        assert!(
            case.store
                .has_delivery_marker(&case.source, SOURCE)
                .unwrap()
        );

        // Change the active contract without attributing v1's submission to v2.
        let files: Vec<_> =
            current.iter().map(|&name| name.to_owned()).collect();
        let revised = flowy_agent_core::WorkContract {
            revision: 2,
            required_items: crate::verify::parse_deliverable_specs(&files),
            ..Default::default()
        };
        case.engine
            .set_session_work_contract(&case.source, revised, None)
            .unwrap();
        let after = case.engine.session(&case.source).unwrap();
        assert_eq!(after.current_task_version(), 2);
        assert_eq!(after.submission_revisions[SOURCE], 1);
        assert_eq!(after.delivery_commits, source.delivery_commits);
        assert_eq!(case.handle.receipt_by_id(receipt_id).unwrap(), receipt);

        let [_, pinned] = case.specs();
        if original == sales {
            assert_eq!(
                after.submission_outcomes[SOURCE],
                SubmissionOutcome::Completed
            );
            let context = case.ready(&pinned);
            assert_eq!(context.deliverables.len(), 1);
            assert_eq!(context.deliverables[0].artifact_id, case.source_id());
        } else {
            assert_eq!(
                after.submission_outcomes[SOURCE],
                SubmissionOutcome::Partial {
                    missing: vec![DETAIL.into()]
                }
            );
            for bound in [None, Some(1)] {
                let result = case.evaluate(&pinned, bound);
                assert!(matches!(result, Invalid(_)), "{bound:?}: {result:?}");
            }
        }
    }
}

#[test]
fn pinned_partial_preserves_proven_file_gaps() {
    use crate::handle::work_events::{
        CommitResultInput, commit_worker_question_result,
    };
    use flowy_agent_core::WorkContract;

    let sales = &[SALES][..];
    let both = &[SALES, DETAIL][..];
    let mut blocked = Vec::new();
    for (declared, gap) in [
        (sales, "data_timestamp"),
        (sales, DETAIL),
        (&[][..], DETAIL),
        (both, DETAIL),
    ] {
        let case = Scenario::new(declared, sales);
        let queue = AcceptanceQueue::new(case.root.path());
        let receipt = queue
            .all()
            .unwrap()
            .into_iter()
            .find(|r| r.submission_id.as_deref() == Some(SOURCE))
            .unwrap();
        assert_eq!(
            receipt.target_session_id.as_deref(),
            Some(case.source.as_str())
        );
        assert_eq!(receipt.expected_task_version, Some(1));
        assert_eq!(receipt.state_at(now_ms()), ReceiptState::Completed);
        assert_eq!(
            receipt
                .expected_deliverables
                .iter()
                .map(flowy_agent_core::RequiredDeliverable::label)
                .collect::<Vec<_>>(),
            declared,
        );
        let partial = SubmissionOutcome::Partial {
            missing: vec![gap.into()],
        };
        if gap == "data_timestamp" {
            case.engine
                .set_submission_outcome(&case.source, SOURCE, partial.clone())
                .unwrap();
        } else if declared == both {
            // SQL retains terminal history. Inject the same missing-receipt
            // condition explicitly after checking retention under pressure.
            let completed = receipt.completed_at_ms.unwrap();
            for offset in 1..=200 {
                let later = completed + offset;
                let other = queue.accept(None, "unrelated", later).unwrap();
                assert!(queue.cancel(&other.id, later).unwrap());
            }
            assert_eq!(
                queue.get(&receipt.id).unwrap().as_ref(),
                Some(&receipt)
            );
            crate::handle::evict_terminal_receipts(case.root.path(), 200);
            assert_eq!(queue.get(&receipt.id).unwrap(), None);
        } else {
            // The effective contract can include obligations beyond this dispatch.
            let effective = WorkContract {
                revision: 1,
                required_items: crate::verify::parse_deliverable_specs(&[
                    SALES.into(),
                    DETAIL.into(),
                ]),
                ..Default::default()
            };
            case.engine
                .set_session_work_contract(&case.source, effective, None)
                .unwrap();
            let _ = commit_worker_question_result(
                &case.engine,
                &case.handle.inner.state,
                CommitResultInput {
                    router_id: &case.router,
                    worker_id: &case.source,
                    receipt_id: Some(&receipt.id),
                    attempt_id: receipt.last_attempt_id.as_deref(),
                    submission_id: Some(SOURCE),
                    is_error: false,
                    error_body: None,
                },
            )
            .unwrap();
            assert_eq!(
                queue.get(&receipt.id).unwrap().as_ref(),
                Some(&receipt)
            );
        }
        let current = WorkContract {
            revision: 2,
            required_items: crate::verify::parse_deliverable_specs(&[
                SALES.into()
            ]),
            ..Default::default()
        };
        case.engine
            .set_session_work_contract(&case.source, current, None)
            .unwrap();
        let source = case.engine.session(&case.source).unwrap();
        assert_eq!(source.current_task_version(), 2);
        assert_eq!(source.submission_revisions[SOURCE], 1);
        assert_eq!(source.submission_outcomes[SOURCE], partial);
        assert!(
            case.store
                .has_delivery_marker(&case.source, SOURCE)
                .unwrap()
        );
        let [_, pinned] = case.specs();
        if gap == "data_timestamp" {
            let context = case.ready(&pinned);
            assert_eq!(context.deliverables.len(), 1);
            assert_eq!(context.deliverables[0].artifact_id, case.source_id());
        } else {
            for bound in [None, Some(1)] {
                blocked.push((declared, bound, case.evaluate(&pinned, bound)));
            }
        }
    }
    assert!(
        blocked
            .iter()
            .all(|(_, _, result)| matches!(result, Invalid(_))),
        "{blocked:?}"
    );
}

mod publication;
