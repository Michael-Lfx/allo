//! Restart reconciliation of previously committed Worker submissions.

use flowy_agent_core::{
    DispatchOrigin, RequiredDeliverable, SessionIndex, SubmissionAttribution,
    SubmissionOutcome, WorkContract,
};

use crate::handle::{
    AcceptanceQueue, AgentHandle, ChatLine, ChatLineRole, ContentBlock,
    LlmConfig, Message, MessageSource, Role, SessionRecord, SessionRole,
    TurnState, now_ms, router::DispatchWorkRequest,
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
fn check_recovery(
    version: Option<u32>,
    declared: &[&str],
    previous: SubmissionOutcome,
    current: &[&str],
    expected: &SubmissionOutcome,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    flowy_core::fs::create_dir_all(root.join("sessions")).unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let past = now_ms().saturating_sub(120_000);
    let router = SessionRecord {
        id: ROUTER.into(),
        role: SessionRole::Router,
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
    for (sub, origin, revision, required) in [
        (OLD, FIRST, version, declared),
        (NEW, SECOND, Some(2), current),
    ] {
        let receipt = queue
            .accept_strict_with_origin(
                WORKER,
                sub,
                Some(origin),
                DispatchOrigin {
                    router_session_id: Some(ROUTER.into()),
                    origin_message_id: Some(origin.into()),
                    expected_task_version: revision,
                    expected_deliverables: files(required),
                    ..Default::default()
                },
                past,
            )
            .unwrap();
        queue.take(&receipt.id, origin, past, 10).unwrap().unwrap();
        assert!(queue.bind(&receipt.id, origin, WORKER, sub, past).unwrap());
        if let Some(rev) = revision {
            worker.submission_revisions.insert(sub.into(), rev);
        }
        worker.submission_attributions.insert(
            sub.into(),
            SubmissionAttribution {
                receipt_id: Some(receipt.id),
                router_session_id: Some(ROUTER.into()),
                origin_message_id: Some(origin.into()),
                ..Default::default()
            },
        );
    }
    SessionIndex {
        active: Some(ROUTER.into()),
        sessions: vec![router, worker],
        ..Default::default()
    }
    .save(root)
    .unwrap();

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
