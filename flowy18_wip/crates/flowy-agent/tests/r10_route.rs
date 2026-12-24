//! Exercise the host entrypoints against disposable, file-backed runtime databases.
mod common;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent::{
    AgentHandle, AgentWorkspace, ChatLine, LlmConfig, PromptSubmission,
    ReceiptState, SessionOrigin,
};
use flowy_agent_core::{AcceptanceQueue, SessionIndex};
use flowy_agent_store::{
    AttemptId, IntakeKind, IntakeStatus, ReceiptId, RuntimeStore, SessionId,
};
use serde_json::{Value, json};

const LIMIT: Duration = Duration::from_secs(20);
type RouteTestResult = Result<(), Box<dyn std::error::Error>>;

fn store(root: &Path) -> Result<Arc<RuntimeStore>, Box<dyn std::error::Error>> {
    RuntimeStore::shared_receipt_store(root, false)?
        .ok_or_else(|| "existing SQL store".into())
}

fn assert_input(
    root: &Path,
    id: &str,
    router: &str,
    text: &str,
    status: IntakeStatus,
) -> RouteTestResult {
    let db = store(root)?;
    let key = ReceiptId::new(id)?;
    let row = db.get_intake(&key)?.ok_or("durable user input")?;
    assert_eq!(row.kind, IntakeKind::UserInput);
    assert_eq!(row.root_session_id, router);
    assert_eq!(row.status, status);
    assert!(
        row.assigned_slot.is_none()
            && row.board_task_id.is_none()
            && row.assignment_id.is_none()
    );
    let payload = db
        .get_intake_payload(&key)?
        .ok_or("durable user input payload")?;
    let body: Value = serde_json::from_str(&payload)?;
    assert_eq!(body["receipt"]["text"], text);
    assert_eq!(body["receipt"]["id"], id);
    let metadata = db
        .receipt_snapshot(id)?
        .ok_or("durable user input receipt snapshot")?;
    assert!(!metadata.work);
    assert_eq!(metadata.status, status.as_db_str());
    assert!(!flowy_core::fs::exists(
        root.join("acceptance/journal.jsonl")
    )?);
    Ok(())
}

fn offline(root: &Path) -> AgentHandle {
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    wait_until(LIMIT, || !handle.is_initializing(), "catalog");
    handle.set_autonomous_drain(false);
    handle
}

fn live_reopen(root: &Path, server: &RouterMockServer) -> AgentHandle {
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    wait_until(LIMIT, || !handle.is_initializing(), "catalog");
    handle.set_autonomous_drain(true);
    handle
}

struct WorkReceiptIdentity<'a> {
    id: &'a str,
    request_id: &'a str,
    work_id: &'a str,
    goal_rev: u64,
    attempt_id: &'a str,
    submission_id: &'a str,
}

fn assert_completed_work_receipt(
    db: &RuntimeStore,
    router: &str,
    expected: &WorkReceiptIdentity<'_>,
) -> RouteTestResult {
    let key = ReceiptId::new(expected.id)?;
    let row = db.get_intake(&key)?.ok_or("durable work intake")?;
    assert_eq!(row.kind, IntakeKind::Work);
    assert_eq!(row.root_session_id, router);
    assert_eq!(
        row.session_id.as_ref().map(SessionId::as_str),
        Some(expected.work_id)
    );
    assert_eq!(row.goal_rev, expected.goal_rev);
    assert_eq!(row.status, IntakeStatus::Completed);
    assert_eq!(row.attempts, 1);
    assert_eq!(
        row.attempt_id.as_ref().map(AttemptId::as_str),
        Some(expected.attempt_id)
    );
    assert_eq!(row.submission_id.as_deref(), Some(expected.submission_id));
    let snapshot = db
        .receipt_snapshot(expected.id)?
        .ok_or("durable work receipt snapshot")?;
    assert!(snapshot.work);
    assert_eq!(snapshot.status, "completed");
    assert_eq!(snapshot.root_session_id.as_deref(), Some(router));
    assert_eq!(
        snapshot.dispatch_request_id.as_deref(),
        Some(expected.request_id)
    );
    assert_eq!(snapshot.attempt_id.as_deref(), Some(expected.attempt_id));
    Ok(())
}

#[test]
fn strict_router_input_survives_restart_and_deleted_target_stays_cancelled()
-> RouteTestResult {
    let root = temp_dir("route-reopen");
    let host = offline(&root);
    let deleted = host.create_router_session()?;
    let cancelled = host.accept_deferred_router(&deleted, "never execute")?;
    assert_input(
        &root,
        &cancelled.id,
        &deleted,
        "never execute",
        IntakeStatus::Queued,
    )?;
    host.delete_session(&deleted)?;
    let router = host.create_router_session()?;
    let accepted = host.accept_deferred_router(&router, "status question")?;
    assert!(accepted.strict_target);
    assert_input(
        &root,
        &accepted.id,
        &router,
        "status question",
        IntakeStatus::Queued,
    )?;
    drop(host);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text("status reply".into())),
    );
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        LIMIT,
        || {
            reopened.receipt_state(&accepted.id)
                == Some(ReceiptState::Completed)
        },
        "restored input",
    );
    assert_eq!(reopened.child_works(&router).len(), 0);
    assert_input(
        &root,
        &accepted.id,
        &router,
        "status question",
        IntakeStatus::Completed,
    )?;
    assert_input(
        &root,
        &cancelled.id,
        &deleted,
        "never execute",
        IntakeStatus::Cancelled,
    )?;
    drop(reopened);
    let last = offline(&root);
    assert_eq!(last.pending_acceptances().len(), 0);
    assert_eq!(last.session_lines(&router).iter().filter(|line|matches!(line,ChatLine::Assistant{text,..} if text.contains("status reply"))).count(),1);
    let calls = server.recorded();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].last_user, "status question");
    Ok(())
}

#[test]
fn matching_prompts_keep_their_project_scope_across_reopen() -> RouteTestResult
{
    let root = temp_dir("route-scope");
    let other = temp_dir("route-other-account");
    let host = offline(&root);
    let router = host.create_router_session()?;
    let mut expected = Vec::new();
    for name in ["north", "south"] {
        let path = root.join(name).join("client");
        std::fs::create_dir_all(&path)?;
        let input = host.accept_deferred_router_submission_with_scope(
            &router,
            PromptSubmission {
                text: "same customer".into(),
                ..Default::default()
            },
            SessionOrigin::Project {
                project_id: Some(name.into()),
            },
            Some(AgentWorkspace {
                project_id: name.into(),
                root: path.clone(),
            }),
        )?;
        assert_input(
            &root,
            &input.id,
            &router,
            "same customer",
            IntakeStatus::Queued,
        )?;
        expected.push((input.id, path));
    }
    assert_ne!(expected[0].0, expected[1].0);
    drop(host);
    let reopened = offline(&root);
    let isolated = offline(&other);
    for (id, path) in expected {
        let recovered =
            reopened.receipt_by_id(&id).ok_or("recovered receipt")?;
        let workspace = recovered
            .draft_target
            .ok_or("recovered draft_target")?
            .workspace
            .ok_or("recovered draft_target workspace")?;
        assert_eq!(workspace.root, path);
        assert!(isolated.receipt_by_id(&id).is_none());
    }
    assert_eq!(reopened.pending_acceptances().len(), 2);
    assert_eq!(isolated.pending_acceptances().len(), 0);
    Ok(())
}

#[test]
fn failed_payload_insert_leaves_no_accepted_receipt() -> RouteTestResult {
    let root = temp_dir("route-rollback");
    let host = offline(&root);
    let router = host.create_router_session()?;
    let db = RuntimeStore::shared_receipt_store(&root, true)?
        .ok_or("shared receipt store")?;
    let path = flowy_core::persistence::windows_extended_path(
        &root.join("runtime.sqlite"),
    );
    #[expect(
        clippy::disallowed_methods,
        reason = "temporary database opened via windows_extended_path"
    )]
    let raw = rusqlite::Connection::open(path)?;
    raw.execute_batch("CREATE TRIGGER reject_payload BEFORE INSERT ON intake_payloads BEGIN SELECT RAISE(ABORT,'simulated payload write failure'); END;")?;
    assert_eq!(
        host.accept_deferred_router(&router, "must fail"),
        Err("notice.session_storage_failed")
    );
    assert_eq!(db.receipt_snapshots()?.len(), 0);
    for sql in [
        "SELECT count(*) FROM unified_intake",
        "SELECT count(*) FROM intake_payloads",
    ] {
        assert_eq!(raw.query_row(sql, [], |row| row.get::<_, i64>(0))?, 0);
    }
    assert!(!flowy_core::fs::exists(
        root.join("acceptance/journal.jsonl")
    )?);
    Ok(())
}

#[test]
fn worker_result_survives_loss_of_the_live_inbox() -> RouteTestResult {
    let root = temp_dir("route-delivery");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|req, _| {
            if !is_router_req(req) {
                return MockReply::Text("verified report 3746".into());
            }
            if req.last_user.starts_with("[WorkEventBatch]")
                || req.last_tool_result.is_some()
            {
                return MockReply::Text("received".into());
            }
            MockReply::ToolCalls(vec![(
                "call-report".into(),
                "dispatch_work".into(),
                json!({"brief":"generate report","request_id":"report-1","mode":"read_only"}),
            )])
        }),
    );
    let host = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router = host.create_router_session()?;
    host.set_autonomous_drain(true);
    host.submit_router_message(&router, 903, "report request")?;
    let queue = AcceptanceQueue::new(root.to_path_buf());
    wait_until(
        LIMIT,
        || {
            queue
                .all()
                .unwrap_or_else(|err| {
                    panic!(
                        "read acceptance queue during worker completion: {err}"
                    )
                })
                .iter()
                .any(|r| {
                    r.router_session_id.as_deref() == Some(router.as_str())
                        && r.completed_at_ms.is_some()
                })
        },
        "worker completion",
    );
    let receipts: Vec<_> = queue
        .all()?
        .into_iter()
        .filter(|r| r.router_session_id.as_deref() == Some(router.as_str()))
        .collect();
    assert_eq!(receipts.len(), 1);
    let id = ReceiptId::new(&receipts[0].id)?;
    let db = store(&root)?;
    wait_until(
        LIMIT,
        || {
            db.get_intake(&id)
                .unwrap_or_else(|err| {
                    panic!("query intake during work SQL settlement: {err}")
                })
                .is_some_and(|r| r.status == IntakeStatus::Completed)
        },
        "work SQL settlement",
    );
    let work = db.get_intake(&id)?.ok_or("settled work intake")?;
    assert_eq!(work.kind, IntakeKind::Work);
    assert_eq!(work.root_session_id, router);
    assert_eq!(work.attempts, 1);
    assert!(
        db.receipt_snapshot(id.as_str())?
            .ok_or("settled work receipt snapshot")?
            .work
    );
    drop(db);
    drop(host);
    let reopened = offline(&root);
    let history = SessionIndex::load(&root)?;
    let results = &history
        .get(&router)
        .ok_or("reopened router history")?
        .question_results;
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].receipt_id.as_deref(), Some(id.as_str()));
    assert_eq!(reopened.session_lines(&router).iter().filter(|line|matches!(line,ChatLine::Assistant{text,..} if text.contains("verified report 3746"))).count(),1);
    assert_eq!(
        server
            .recorded()
            .iter()
            .filter(|req| !is_router_req(req))
            .count(),
        1
    );
    assert!(!flowy_core::fs::exists(
        root.join("acceptance/journal.jsonl")
    )?);
    Ok(())
}

// `HostState::router_inboxes` is strictly an in-memory per-Router event map
// with no SQLite table or disk file; its lifetime ends when `AgentHandle`
// (`RuntimeOwner`) is dropped. Dropping `host` therefore clears the real
// Router Inbox without forging logs or mutating kernel internals.
#[test]
fn worker_revision_receipts_survive_inbox_loss_and_reopen_without_rerun()
-> RouteTestResult {
    let root = temp_dir("route-delivery-revision");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|req, _| {
            if !is_router_req(req) {
                if req.last_user.contains("revise report") {
                    return MockReply::Text(
                        "verified revised report 4857".into(),
                    );
                }
                return MockReply::Text("verified initial report 3746".into());
            }
            if req.last_user.starts_with("[WorkEventBatch]")
                || req.last_tool_result.is_some()
            {
                return MockReply::Text("received".into());
            }
            MockReply::ToolCalls(vec![(
                "call-report-v1".into(),
                "dispatch_work".into(),
                json!({"brief":"generate report","request_id":"report-1","mode":"read_only"}),
            )])
        }),
    );
    let host = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router = host.create_router_session()?;
    host.set_autonomous_drain(true);
    host.submit_router_message(&router, 904, "report request")?;

    let queue = AcceptanceQueue::new(root.to_path_buf());
    wait_until(
        LIMIT,
        || {
            queue
                .all()
                .unwrap_or_else(|err| {
                    panic!(
                        "read acceptance queue during initial worker completion: {err}"
                    )
                })
                .iter()
                .any(|r| {
                    r.router_session_id.as_deref() == Some(router.as_str())
                        && r.completed_at_ms.is_some()
                })
        },
        "initial worker completion",
    );
    let first = {
        let receipts: Vec<_> = queue
            .all()?
            .into_iter()
            .filter(|r| r.router_session_id.as_deref() == Some(router.as_str()))
            .collect();
        assert_eq!(receipts.len(), 1);
        receipts.into_iter().next().ok_or("first worker receipt")?
    };
    let work_id = first
        .target_session_id
        .clone()
        .ok_or("initial worker session id")?;
    let first_id = ReceiptId::new(first.id.as_str())?;
    let db = store(&root)?;
    wait_until(
        LIMIT,
        || {
            db.get_intake(&first_id)
                .unwrap_or_else(|err| {
                    panic!(
                        "query initial intake during work SQL settlement: {err}"
                    )
                })
                .is_some_and(|r| r.status == IntakeStatus::Completed)
        },
        "initial work SQL settlement",
    );
    wait_idle(&host, &router, "router idle after initial dispatch");
    wait_idle(&host, &work_id, "worker idle after initial receipt");
    let first_attempt = first
        .last_attempt_id
        .clone()
        .ok_or("initial receipt attempt id")?;
    let first_sub = first
        .submission_id
        .clone()
        .ok_or("initial receipt submission id")?;
    let first_identity = WorkReceiptIdentity {
        id: &first.id,
        request_id: "report-1",
        work_id: &work_id,
        goal_rev: 1,
        attempt_id: &first_attempt,
        submission_id: &first_sub,
    };
    assert_completed_work_receipt(&db, &router, &first_identity)?;
    {
        let history = SessionIndex::load(&root)?;
        let results = &history
            .get(&router)
            .ok_or("router history after initial receipt")?
            .question_results;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].receipt_id.as_deref(), Some(first.id.as_str()));
        assert_eq!(results[0].contract_revision, 1);
        assert!(results[0].body.contains("verified initial report 3746"));
    }

    let revised_dispatch =
        host.revise_work(&router, &work_id, "revise report", "report-2")?;
    assert_eq!(revised_dispatch.work_id, work_id);
    assert_ne!(revised_dispatch.receipt_id, first.id);
    assert!(!revised_dispatch.deduplicated);
    let revised_id = ReceiptId::new(revised_dispatch.receipt_id.as_str())?;
    wait_until(
        LIMIT,
        || {
            queue
                .get(&revised_dispatch.receipt_id)
                .unwrap_or_else(|err| {
                    panic!(
                        "read revised receipt during worker completion: {err}"
                    )
                })
                .is_some_and(|r| r.completed_at_ms.is_some())
        },
        "revised worker completion",
    );
    wait_until(
        LIMIT,
        || {
            db.get_intake(&revised_id)
                .unwrap_or_else(|err| {
                    panic!(
                        "query revised intake during work SQL settlement: {err}"
                    )
                })
                .is_some_and(|r| r.status == IntakeStatus::Completed)
        },
        "revised work SQL settlement",
    );
    wait_idle(&host, &work_id, "worker idle after revised receipt");
    wait_idle(&host, &router, "router idle after revised receipt");

    let revised = queue
        .get(&revised_dispatch.receipt_id)?
        .ok_or("revised receipt")?;
    assert_eq!(revised.target_session_id.as_deref(), Some(work_id.as_str()));
    assert_eq!(revised.expected_task_version, Some(2));
    assert_eq!(revised.attempts, 1);
    assert!(!revised.cancelled);
    let revised_attempt = revised
        .last_attempt_id
        .clone()
        .ok_or("revised receipt attempt id")?;
    let revised_sub = revised
        .submission_id
        .clone()
        .ok_or("revised receipt submission id")?;
    assert_ne!(revised_attempt, first_attempt);
    assert_ne!(revised_sub, first_sub);
    let revised_identity = WorkReceiptIdentity {
        id: &revised.id,
        request_id: "report-2",
        work_id: &work_id,
        goal_rev: 2,
        attempt_id: &revised_attempt,
        submission_id: &revised_sub,
    };
    assert_completed_work_receipt(&db, &router, &first_identity)?;
    assert_completed_work_receipt(&db, &router, &revised_identity)?;
    let total_calls_before_restart = server.recorded().len();
    assert_eq!(
        server
            .recorded()
            .iter()
            .filter(|req| !is_router_req(req))
            .count(),
        2
    );

    // Clear the live in-memory Router Inbox (`HostState::router_inboxes`) by
    // dropping the host, then reopen twice with live autonomous drain enabled.
    drop(db);
    drop(host);

    let expected_origin = format!("submission-{:032x}", 904_u128);
    let expected_result_key = format!("receipt:{}", revised.id);
    let expected_message_id = format!("qres:{expected_result_key}");
    let assert_restored = |reopened: &AgentHandle| -> RouteTestResult {
        assert_eq!(reopened.pending_acceptances().len(), 0);
        assert!(reopened.run_accepted_once()?.is_none());
        assert!(!reopened.has_busy_session());
        assert_eq!(
            reopened.receipt_state(&first.id),
            Some(ReceiptState::Completed)
        );
        assert_eq!(
            reopened.receipt_state(&revised.id),
            Some(ReceiptState::Completed)
        );
        assert_eq!(
            reopened.work_revision_receipt_state(
                &router, &work_id, "report-1", None,
            )?,
            Some((first.id.clone(), ReceiptState::Completed))
        );
        assert_eq!(
            reopened.work_revision_receipt_state(
                &router, &work_id, "report-2", None,
            )?,
            Some((revised.id.clone(), ReceiptState::Completed))
        );
        let receipts: Vec<_> = queue
            .all()?
            .into_iter()
            .filter(|r| r.router_session_id.as_deref() == Some(router.as_str()))
            .collect();
        assert_eq!(receipts.len(), 2);
        assert!(receipts.iter().all(|r| {
            r.target_session_id.as_deref() == Some(work_id.as_str())
                && r.completed_at_ms.is_some()
                && !r.cancelled
                && r.attempts == 1
        }));

        let db = store(&root)?;
        assert_completed_work_receipt(&db, &router, &first_identity)?;
        assert_completed_work_receipt(&db, &router, &revised_identity)?;
        drop(db);

        let works = reopened.child_works(&router);
        assert_eq!(works.len(), 1);
        assert_eq!(works[0].work_id, work_id);
        assert_eq!(works[0].contract_revision, Some(2));

        let history = SessionIndex::load(&root)?;
        let router_rec =
            history.get(&router).ok_or("restored router session")?;
        assert_eq!(router_rec.dispatch_requests["report-1"].worker_id, work_id);
        assert_eq!(
            router_rec.dispatch_requests["report-1"].receipt_id,
            first.id
        );
        assert_eq!(router_rec.dispatch_requests["report-2"].worker_id, work_id);
        assert_eq!(
            router_rec.dispatch_requests["report-2"].receipt_id,
            revised.id
        );
        let worker_rec =
            history.get(&work_id).ok_or("restored worker session")?;
        assert_eq!(worker_rec.active_task_version, Some(2));
        assert_eq!(worker_rec.submission_revisions.get(&first_sub), Some(&1));
        assert_eq!(worker_rec.submission_revisions.get(&revised_sub), Some(&2));
        assert_eq!(
            worker_rec.submission_attributions[&first_sub]
                .receipt_id
                .as_deref(),
            Some(first.id.as_str())
        );
        assert_eq!(
            worker_rec.submission_attributions[&first_sub]
                .attempt_id
                .as_deref(),
            Some(first_attempt.as_str())
        );
        assert_eq!(
            worker_rec.submission_attributions[&revised_sub]
                .receipt_id
                .as_deref(),
            Some(revised.id.as_str())
        );
        assert_eq!(
            worker_rec.submission_attributions[&revised_sub]
                .attempt_id
                .as_deref(),
            Some(revised_attempt.as_str())
        );
        assert_eq!(
            worker_rec.receipt_attributions[&first.id]
                .receipt_id
                .as_deref(),
            Some(first.id.as_str())
        );
        assert_eq!(
            worker_rec.receipt_attributions[&revised.id]
                .receipt_id
                .as_deref(),
            Some(revised.id.as_str())
        );
        assert!(worker_rec.revision_ledger.iter().any(|entry| {
            entry.correction_id == "report-2"
                && entry.target_version == 2
                && entry.receipt_id.as_deref() == Some(revised.id.as_str())
        }));

        let results = &router_rec.question_results;
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].worker_id, work_id);
        assert_eq!(
            results[0].origin_message_id.as_deref(),
            Some(expected_origin.as_str())
        );
        assert_eq!(results[0].receipt_id.as_deref(), Some(revised.id.as_str()));
        assert_eq!(results[0].result_key, expected_result_key);
        assert_eq!(
            results[0].attempt_id.as_deref(),
            Some(revised_attempt.as_str())
        );
        assert_eq!(
            results[0].submission_id.as_deref(),
            Some(revised_sub.as_str())
        );
        assert_eq!(results[0].contract_revision, 2);
        assert!(results[0].body.contains("verified revised report 4857"));
        assert!(results[0].delivered_to_chat);

        let lines = reopened.session_lines(&router);
        let revised_lines: Vec<_> = lines
            .iter()
            .filter_map(|line| match line {
                ChatLine::Assistant { text, message_id }
                    if text.contains("verified revised report 4857") =>
                {
                    Some(message_id.as_deref())
                }
                _ => None,
            })
            .collect();
        assert_eq!(revised_lines, [Some(expected_message_id.as_str())]);
        assert_eq!(
            lines
                .iter()
                .filter(|line| matches!(
                    line,
                    ChatLine::Assistant { text, .. }
                        if text.contains("verified initial report 3746")
                ))
                .count(),
            0
        );
        assert_eq!(
            server
                .recorded()
                .iter()
                .filter(|req| !is_router_req(req))
                .count(),
            2
        );
        assert_eq!(server.recorded().len(), total_calls_before_restart);
        assert!(!flowy_core::fs::exists(
            root.join("acceptance/journal.jsonl")
        )?);
        Ok(())
    };

    let reopened = live_reopen(&root, &server);
    assert_restored(&reopened)?;
    drop(reopened);

    let reopened_again = live_reopen(&root, &server);
    assert_restored(&reopened_again)?;
    drop(reopened_again);
    Ok(())
}
