//! Restart reconciliation of previously committed Worker submissions.

use flowy_agent_core::{
    DispatchOrigin, DispatchRecord, RequiredDeliverable, SessionIndex,
    SessionOrigin, SubmissionAttribution, SubmissionOutcome, WorkContract,
};
use flowy_agent_store::{
    IntakeClaimOutcome, IntakeClaimRequest, ReceiptId, SessionId, StoreError,
    WorkSlotId,
};

use crate::handle::{
    AcceptanceQueue, AgentHandle, ChatHistoryDirection,
    ChatHistoryWindowRequest, ChatLine, ChatLineRole, ContentBlock, LlmConfig,
    Message, MessageSource, QuestionTurnPhase, Role, SessionRecord,
    SessionRole, TurnState, now_ms,
    router::{DispatchWorkRequest, dispatch_fingerprint},
    work::WorkPoolCoordinator,
};

const ROUTER: &str = "settlement-router";
const WORKER: &str = "settlement-worker";
const FIRST: &str = "submission-00000000000000000000000000000001";
const SECOND: &str = "submission-00000000000000000000000000000002";
const OLD: &str = "submission-000000000000000000000000000000a1";
const NEW: &str = "submission-000000000000000000000000000000a2";
const OLD_BODY: &str = "The count is 17.";
const NEW_BODY: &str = "The revised count is 21.";
const REPORT: &str = "report.csv";

fn message(id: &str, role: Role, text: &str) -> Message {
    Message {
        id: id.into(),
        source: if role == Role::User {
            MessageSource::User
        } else {
            MessageSource::Model {
                provider: "offline".into(),
                model: "history".into(),
            }
        },
        role,
        content: vec![ContentBlock::text(text)],
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn files(names: &[&str]) -> Vec<RequiredDeliverable> {
    names
        .iter()
        .map(|&name| RequiredDeliverable {
            filename: Some(name.into()),
            extension: "csv".into(),
        })
        .collect()
}

fn missing(names: &[&str]) -> SubmissionOutcome {
    SubmissionOutcome::Partial {
        missing: names.iter().map(|&name| name.to_owned()).collect(),
    }
}

// Seed the crash boundary after both turns committed but before journal
// settlement. A normal revision cancels the first receipt (tested below).
fn seed_recovery(
    version: Option<u32>,
    declared: &[&str],
    previous: SubmissionOutcome,
    current: &[&str],
    request_ids: Option<[&str; 2]>,
) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    flowy_core::fs::create_dir_all(root.join("sessions")).unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let pool = WorkPoolCoordinator::new(root.to_path_buf());
    pool.acquire_execution_authority().unwrap();
    let past = now_ms().saturating_sub(120_000);
    let mut router = SessionRecord {
        id: ROUTER.into(),
        role: SessionRole::Router,
        origin: SessionOrigin::Home,
        messages: vec![
            message(FIRST, Role::User, "Give the count."),
            message(SECOND, Role::User, "Revise the count."),
        ],
        ..Default::default()
    };
    let mut worker = SessionRecord {
        id: WORKER.into(),
        title: "Count".into(),
        titled: true,
        role: SessionRole::Worker,
        origin: SessionOrigin::Home,
        root_session_id: Some(ROUTER.into()),
        status: TurnState::Completed,
        active_task_version: Some(2),
        work_contract: Some(WorkContract {
            revision: 2,
            required_items: files(current),
            ..Default::default()
        }),
        messages: vec![
            message(OLD, Role::User, "Original count"),
            message("original", Role::Assistant, OLD_BODY),
            message(NEW, Role::User, "Revised count"),
            message("revised", Role::Assistant, NEW_BODY),
        ],
        submission_outcomes: [
            (OLD.into(), previous),
            (NEW.into(), SubmissionOutcome::Completed),
        ]
        .into(),
        ..Default::default()
    };
    let [first_request, second_request] =
        request_ids.unwrap_or([FIRST, SECOND]);
    for (slot, sub, origin, revision, required, request) in [
        (0_u8, OLD, FIRST, version, declared, first_request),
        (1_u8, NEW, SECOND, Some(2), current, second_request),
    ] {
        let past = past + u64::from(request_ids.is_some() && sub == NEW);
        let receipt = queue
            .accept_strict_with_origin(
                WORKER,
                sub,
                Some(request),
                DispatchOrigin {
                    router_session_id: Some(ROUTER.into()),
                    origin_message_id: Some(origin.into()),
                    dispatch_identity: request_ids
                        .map(|_| format!("req:{request}")),
                    dispatch_fingerprint: request_ids.map(|_| {
                        dispatch_fingerprint(
                            "dispatch",
                            (sub == NEW).then_some(WORKER),
                            None,
                            sub,
                            &[],
                        )
                    }),
                    expected_task_version: revision,
                    expected_deliverables: files(required),
                    ..Default::default()
                },
                past,
            )
            .unwrap();
        pool.enqueue_worker(&receipt, &worker).unwrap();
        let now = i64::try_from(now_ms()).unwrap_or(i64::MAX - 60_000);
        let attempt = pool
            .with_execution_lease(|store, lease| {
                let rid = ReceiptId::new(&receipt.id)?;
                let sid = SessionId::new(WORKER)?;
                let IntakeClaimOutcome::Claimed(claimed) = store.claim_intake(
                    lease,
                    &IntakeClaimRequest {
                        receipt_id: rid.clone(),
                        submission_id: Some(sub.to_owned()),
                        slot: Some(WorkSlotId::new(slot)?),
                        session_id: Some(sid.clone()),
                        lease_until_ms: now + 60_000,
                        now_ms: now,
                    },
                )?
                else {
                    return Err(StoreError::RouterTaskConflict);
                };
                let attempt =
                    claimed.attempt_id.ok_or(StoreError::RouterTaskConflict)?;
                store.bind_intake_execution(
                    lease, &rid, &attempt, &sid, sub, now,
                )?;
                Ok(attempt.as_str().to_owned())
            })
            .unwrap();
        queue
            .take(&receipt.id, &attempt, past, 10)
            .unwrap()
            .unwrap();
        assert!(
            queue
                .bind(&receipt.id, &attempt, WORKER, sub, past)
                .unwrap()
        );
        if let Some(fingerprint) = receipt.dispatch_fingerprint {
            router.dispatch_requests.insert(
                request.into(),
                DispatchRecord {
                    request_id: request.into(),
                    fingerprint,
                    worker_id: WORKER.into(),
                    receipt_id: receipt.id.clone(),
                    origin_message_id: Some(origin.into()),
                    dispatch_identity: receipt.dispatch_identity,
                    created_at_ms: receipt.created_at_ms,
                },
            );
        }
        if let Some(rev) = revision {
            worker.submission_revisions.insert(sub.into(), rev);
        }
        worker.submission_attributions.insert(
            sub.into(),
            SubmissionAttribution {
                receipt_id: Some(receipt.id),
                attempt_id: Some(attempt),
                router_session_id: Some(ROUTER.into()),
                origin_message_id: Some(origin.into()),
                ..Default::default()
            },
        );
    }
    pool.release_execution_authority_on_drop();
    drop(pool);
    SessionIndex {
        active: Some(ROUTER.into()),
        sessions: vec![router, worker],
        ..Default::default()
    }
    .save(root)
    .unwrap();

    dir
}

fn check_recovery(
    version: Option<u32>,
    declared: &[&str],
    previous: SubmissionOutcome,
    current: &[&str],
    expected: &SubmissionOutcome,
) {
    let dir = seed_recovery(version, declared, previous, current, None);
    let root = dir.path();
    let queue = AcceptanceQueue::new(root);
    let old_missing = match expected {
        SubmissionOutcome::Partial { missing } => {
            missing.iter().map(String::as_str).collect()
        }
        _ => Vec::new(),
    };
    for _ in 0..2 {
        let handle =
            AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
        handle.select_session(ROUTER).unwrap();
        let disk = SessionIndex::load(root).unwrap();
        let saved = disk.get(WORKER).unwrap();
        assert_eq!(&saved.submission_outcomes[OLD], expected);
        let latest = if current.is_empty() {
            SubmissionOutcome::Completed
        } else {
            missing(current)
        };
        assert_eq!(saved.submission_outcomes[NEW], latest);
        let results = &disk.get(ROUTER).unwrap().question_results;
        assert_eq!(results.len(), 2);
        let history = handle.chat_history();
        for (sub, origin, rev, body, required) in [
            (
                OLD,
                FIRST,
                version.unwrap_or(0),
                OLD_BODY,
                old_missing.as_slice(),
            ),
            (NEW, SECOND, 2, NEW_BODY, current),
        ] {
            let result = results
                .iter()
                .find(|r| r.submission_id.as_deref() == Some(sub))
                .unwrap();
            assert_eq!(result.origin_message_id.as_deref(), Some(origin));
            assert_eq!(result.contract_revision, rev);
            assert_eq!(result.body, body);
            assert_eq!(result.missing_items, required);
            let id = saved.submission_attributions[sub]
                .receipt_id
                .as_deref()
                .unwrap();
            assert_eq!(result.receipt_id.as_deref(), Some(id));
            let receipt = queue.get(id).unwrap().unwrap();
            assert!(receipt.completed_at_ms.is_some());
            assert_eq!(receipt.attempts, 1);
            let mut replies =
                history.rows.iter().enumerate().filter_map(|(index, row)| {
                    match row {
                        ChatLine::Assistant { text, .. }
                            if text.contains(body)
                                && history.role_at(index)
                                    == ChatLineRole::PublicReply =>
                        {
                            Some(text)
                        }
                        _ => None,
                    }
                });
            let reply = replies.next().expect("one public reply per origin");
            assert!(replies.next().is_none());
            assert_eq!(reply.contains(REPORT), required.contains(&REPORT));
            for &item in required {
                assert_eq!(reply.matches(item).count(), 1);
            }
        }
    }
}

#[test]
fn recovery_does_not_apply_later_requirements_to_completed_text() {
    check_recovery(
        Some(1),
        &[],
        SubmissionOutcome::Completed,
        &[REPORT],
        &SubmissionOutcome::Completed,
    );
}

#[test]
fn recovery_verifies_files_pinned_to_the_original_receipt() {
    check_recovery(
        Some(1),
        &[REPORT],
        SubmissionOutcome::Completed,
        &[],
        &missing(&[REPORT]),
    );
}

#[test]
fn recovery_preserves_missing_items_beyond_the_dispatch_list() {
    check_recovery(
        Some(1),
        &[REPORT],
        missing(&["detail.csv"]),
        &[],
        &missing(&["detail.csv", REPORT]),
    );
    let previous = missing(&[REPORT, "detail.csv"]);
    check_recovery(Some(1), &[REPORT], previous.clone(), &[], &previous);
}

#[test]
fn recovery_keeps_unversioned_partial_when_the_contract_is_unknown() {
    let previous = missing(&["detail.csv"]);
    check_recovery(None, &[], previous.clone(), &[REPORT], &previous);
}

#[test]
fn ordinary_revision_cancels_the_prior_receipt_before_restart() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    let router = handle.create_router_session().unwrap();
    let first = handle
        .inner
        .dispatch_work_from_router(
            &router,
            DispatchWorkRequest {
                brief: "Give the count.".into(),
                request_id: Some("first-count".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let revised = handle
        .revise_work(
            &router,
            &first.work_id,
            "Revise the count.",
            "second-count",
        )
        .unwrap();
    drop(handle);
    let _reopened =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let old = queue.get(&first.receipt_id).unwrap().unwrap();
    assert!(old.cancelled);
    assert_eq!(old.completed_at_ms, None);
    assert_eq!(old.attempts, 0);
    let new = queue.get(&revised.receipt_id).unwrap().unwrap();
    assert!(!new.cancelled);
    assert_eq!(new.expected_task_version, Some(2));
    assert_eq!(new.attempts, 0);
}

#[test]
fn later_completion_does_not_mark_an_earlier_partial_question_complete() {
    // Request keys sort independently of the two turns' chronology.
    for keys in [["z", "a"], ["a", "z"]] {
        let dir = seed_recovery(
            Some(1),
            &[REPORT],
            SubmissionOutcome::Completed,
            &[],
            Some(keys),
        );
        for opening in 0..2 {
            let handle = AgentHandle::with_config(
                dir.path().to_path_buf(),
                LlmConfig::default(),
            );
            handle.select_session(ROUTER).unwrap();
            let disk = SessionIndex::load(dir.path()).unwrap();
            let outcomes = &disk.get(WORKER).unwrap().submission_outcomes;
            assert_eq!(outcomes[OLD], missing(&[REPORT]));
            assert_eq!(outcomes[NEW], SubmissionOutcome::Completed);
            let router = disk.get(ROUTER).unwrap();
            assert_eq!(router.dispatch_requests.len(), 2);
            for (key, origin) in keys.into_iter().zip([FIRST, SECOND]) {
                let result = router
                    .question_results
                    .iter()
                    .find(|r| r.origin_message_id.as_deref() == Some(origin))
                    .unwrap();
                assert_eq!(
                    result.receipt_id.as_ref(),
                    Some(&router.dispatch_requests[key].receipt_id)
                );
            }
            let window =
                handle.chat_history_window(&ChatHistoryWindowRequest {
                    session_id: ROUTER.into(),
                    view_instance: 1,
                    request_seq: 1,
                    direction: ChatHistoryDirection::Latest,
                    max_turns: 2,
                    max_bytes: 4096,
                    known_revision: None,
                    known_summary_revision: None,
                });
            let badges =
                [handle.chat_history(), window.history].map(|history| {
                    for (body, incomplete) in
                        [(OLD_BODY, true), (NEW_BODY, false)]
                    {
                        let reply = history
                            .rows
                            .iter()
                            .enumerate()
                            .find_map(|(i, line)| match line {
                                ChatLine::Assistant { text, .. }
                                    if text.contains(body)
                                        && history.role_at(i)
                                            == ChatLineRole::PublicReply =>
                                {
                                    Some(text)
                                }
                                _ => None,
                            })
                            .unwrap();
                        assert_eq!(reply.contains(REPORT), incomplete);
                    }
                    history
                        .question_statuses
                        .into_iter()
                        .map(|s| {
                            (s.origin_key, s.turn_index, s.phase, s.work_id)
                        })
                        .collect::<Vec<_>>()
                });
            let expected = vec![(
                format!("msg:{SECOND}"),
                1,
                QuestionTurnPhase::Completed,
                Some(WORKER.to_owned()),
            )];
            assert_eq!(
                badges,
                [expected.clone(), expected],
                "keys={keys:?}, opening={opening}"
            );
        }
    }
}
