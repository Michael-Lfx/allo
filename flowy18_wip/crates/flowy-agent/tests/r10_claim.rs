//! Cross the real acceptance snapshot, assignment gate, delivery and reopen boundaries.
use flowy_agent_core::{AcceptanceQueue, DispatchOrigin, PromptSubmission};
use flowy_agent_store::{
    AssignmentDraft, AssignmentOutcome, BootId, ContentDigest,
    HostImmutableConfig, IntakeClaimOutcome, IntakeClaimRequest,
    IntakeSettleRequest, IntakeStatus, ReceiptId, RouterTaskDraft,
    RouterTaskScope, RuntimeStore, SessionId, TaskId, WorkQueueItem,
    WorkQueueStatus, WorkSlotId,
};
use flowy_core::{fs, persistence::atomic_write_durable};
use std::sync::Barrier;

#[test]
fn assignment_snapshot_survives_launch_failure_and_only_the_winner_delivers()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    let db = root.path().join("runtime.sqlite");
    let output = root.path().join("quote.txt");
    let open = || {
        RuntimeStore::open(
            &db,
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .map(|s| s.with_intake_clock(|| 100))
    };
    let store = open()?;
    let (lease, _) = store.acquire_execution_authority()?;
    let scope = RouterTaskScope {
        root_session_id: "sales".into(),
        scope_key: "home".into(),
    };
    let task = store
        .save_router_tasks(
            &scope,
            "plan",
            None,
            &[RouterTaskDraft {
                item_key: "quote".into(),
                title: "Quote".into(),
                acceptance: "Write quote.txt".into(),
                depends_on: vec![],
            }],
        )?
        .remove(0);
    let a = store
        .prepare_assignments(
            &scope,
            &task.task_id,
            task.goal_rev,
            &[AssignmentDraft {
                slot_key: "quote".into(),
                required: true,
                operation_key: "quote-1".into(),
                grant_id: "grant".into(),
                origin_id: "question".into(),
                fingerprint: ContentDigest::from_bytes(b"quote"),
            }],
        )?
        .remove(0);
    let worker = "worker";
    let reserved = store.reserve_assignment(&scope, &a, worker, 1)?;
    let aid = a.assignment_id.as_str();
    let queue = AcceptanceQueue::new(root.path().to_path_buf());
    let accept = |text: &str| {
        queue.accept_assignment(
            aid,
            worker,
            PromptSubmission {
                text: text.into(),
                ..Default::default()
            },
            DispatchOrigin {
                router_session_id: Some(scope.root_session_id.clone()),
                origin_message_id: Some("question".into()),
                dispatch_identity: Some(format!("req:{aid}")),
                dispatch_fingerprint: Some("quote-1".into()),
                expected_task_version: Some(1),
                ..Default::default()
            },
            100,
        )
    };
    let receipt = accept("quote")?;
    assert_eq!(accept("quote")?, receipt);
    let Err(overwrite_err) = accept("overwrite") else {
        return Err("expected AlreadyExists on overwrite".into());
    };
    assert_eq!(overwrite_err.kind(), std::io::ErrorKind::AlreadyExists);
    let rid = ReceiptId::new(&receipt.id)?;
    let item = WorkQueueItem {
        task_id: TaskId::new(&receipt.id)?,
        session_id: SessionId::new(worker)?,
        task_scope_id: None,
        status: WorkQueueStatus::Queued,
        priority: 0,
        assigned_slot: None,
        payload_json: serde_json::to_string(&receipt.text)?,
        created_at_ms: 100,
        updated_at_ms: 100,
    };
    let mut foreign = scope.clone();
    foreign.scope_key = "other".into();
    assert!(
        store
            .bind_assignment(&foreign, &reserved, &item, None, "[]")
            .is_err()
    );
    assert!(store.get_intake(&rid)?.is_none());
    let bound = store.bind_assignment(&scope, &reserved, &item, None, "[]")?;
    let plan = store.publish_assignment(&scope, &bound)?;
    let req = |slot: u8| -> flowy_agent_store::StoreResult<IntakeClaimRequest> {
        Ok(IntakeClaimRequest {
            receipt_id: rid.clone(),
            submission_id: Some(format!("sub-{slot}")),
            slot: Some(WorkSlotId::new(slot)?),
            session_id: Some(item.session_id.clone()),
            lease_until_ms: 900,
            now_ms: 101,
        })
    };
    assert!(
        store
            .claim_work_assignment(&lease, &foreign, &plan, &req(0)?)
            .is_err()
    );
    assert!(matches!(
        store.claim_intake(&lease, &req(0)?)?,
        IntakeClaimOutcome::NotClaimable { .. }
    ));
    let IntakeClaimOutcome::Claimed(first) =
        store.claim_work_assignment(&lease, &scope, &plan, &req(0)?)?
    else {
        return Err("launch reservation".into());
    };
    let old = first.attempt_id.as_ref().ok_or("first claim attempt_id")?;
    assert!(
        queue
            .take_assignment(aid, &receipt.id, old.as_str(), 101, 500)?
            .is_some()
    );
    // Fail synchronously before a worker thread starts. Both stores must release their reservation.
    assert!(queue.release_unstarted_assignment(
        &receipt.id,
        old.as_str(),
        102
    )?);
    store.rollback_unstarted_intake(&lease, &rid, old)?;
    assert_eq!(store.list_running_work_items()?.len(), 0);
    assert!(!fs::exists(&output)?);
    let retry = store.assignment(&scope, &a.assignment_id)?;
    let barrier = Barrier::new(2);
    let (first_outcome, second_joined) = std::thread::scope(|threads| {
        let claim = |slot| {
            barrier.wait();
            req(slot).and_then(|request| {
                store.claim_work_assignment(&lease, &scope, &retry, &request)
            })
        };
        let other = threads.spawn(move || claim(1));
        (claim(2), other.join())
    });
    let second_outcome = second_joined
        .map_err(|err| format!("claim thread panicked: {err:?}"))?;
    let outcomes = [first_outcome, second_outcome];
    let mut winners = Vec::new();
    for result in outcomes {
        match result? {
            IntakeClaimOutcome::Claimed(row) => winners.push(*row),
            IntakeClaimOutcome::NotClaimable { reason } => {
                assert_eq!(reason, "not_queued");
            }
        }
    }
    assert_eq!(winners.len(), 1);
    let winner = winners.remove(0);
    let attempt = winner.attempt_id.as_ref().ok_or("winner attempt_id")?;
    let submission = winner
        .submission_id
        .as_deref()
        .ok_or("winner submission_id")?;
    assert_ne!(attempt, old);
    assert!(
        queue
            .take_assignment(aid, &receipt.id, attempt.as_str(), 103, 500)?
            .is_some()
    );
    assert!(queue.bind(
        &receipt.id,
        attempt.as_str(),
        worker,
        submission,
        104
    )?);
    store.bind_intake_execution(
        &lease,
        &rid,
        attempt,
        &item.session_id,
        submission,
        104,
    )?;
    assert!(!queue.complete(&receipt.id, old.as_str(), 105)?);
    assert!(store.rollback_unstarted_intake(&lease, &rid, old).is_err());
    let body = b"quote: 42";
    atomic_write_durable(&output, body)?;
    let mut settle = IntakeSettleRequest {
        receipt_id: rid.clone(),
        attempt_id: old.clone(),
        goal_rev: winner.goal_rev,
        auth_epoch: winner.auth_epoch,
        stop_epoch: winner.stop_epoch,
        terminal_status: IntakeStatus::Completed,
        delivery_path: Some(output.display().to_string()),
        delivery_sha256: Some(ContentDigest::from_bytes(body)),
        error_summary: None,
        followup_key: Some("quote-visible".into()),
        now_ms: 106,
    };
    assert!(store.settle_intake(&lease, &settle).is_err());
    assert!(!store.is_followup_consumed("quote-visible")?);
    settle.attempt_id = attempt.clone();
    store.settle_intake(&lease, &settle)?;
    let active = store.assignment(&scope, &a.assignment_id)?;
    store.settle_assignment(&scope, &active, AssignmentOutcome::Verified)?;
    assert!(queue.complete(&receipt.id, attempt.as_str(), 107)?);
    lease.mark_clean_exit(&store)?;
    drop((queue, store));
    let reopened = open()?;
    let recorded =
        reopened.get_intake(&rid)?.ok_or("reopened intake record")?;
    let message = AcceptanceQueue::new(root.path().to_path_buf())
        .find_assignment(aid)?
        .ok_or("reopened assignment message")?;
    assert_eq!(message.id, receipt.id);
    assert_eq!(message.last_attempt_id.as_deref(), Some(attempt.as_str()));
    assert_eq!(message.submission_id, recorded.submission_id);
    assert_eq!(message.completed_at_ms, Some(107));
    assert_eq!(recorded.status, IntakeStatus::Completed);
    let bytes =
        fs::read(recorded.delivery_path.ok_or("recorded delivery_path")?)?;
    assert_eq!(bytes, body);
    assert_eq!(
        recorded.delivery_sha256,
        Some(ContentDigest::from_bytes(&bytes))
    );
    assert!(
        reopened
            .assignment_progress(&scope, &task)?
            .required_verified
    );
    Ok(())
}

use flowy_agent_store::{
    CURRENT_SCHEMA_VERSION, ExternalOpIntentDraft,
    ExternalOpReconciliationProof, ExternalOpSettleRequest, ExternalOpState,
    IntakeDraft, IntakeKind, OperationKey,
};
use std::{
    path::Path,
    process::{Child, Command},
    time::{Duration, Instant},
};
type TestResult = Result<(), Box<dyn std::error::Error>>;

const CRASH_ROOT: &str = "FLOWY_R10_CLAIM_TEST_ROOT";
const CRASH_POINT: &str = "FLOWY_R10_CLAIM_TEST_POINT";
struct CrashChild(Child);
impl Drop for CrashChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn pause_for_parent(root: &Path) -> TestResult {
    atomic_write_durable(&root.join("paused"), b"ready")?;
    std::thread::sleep(Duration::from_secs(45));
    Err("parent did not terminate child".into())
}

fn crash_child(root: &Path, point: &str) -> TestResult {
    assert!(
        root.file_name()
            .ok_or("crash child root file_name")?
            .to_string_lossy()
            .starts_with("r10-claim-")
    );
    assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    assert!(matches!(point, "before_commit" | "after_commit" | "effect"));
    let path = root.join("runtime.sqlite");
    assert!(!fs::exists(&path)?);
    let store = RuntimeStore::open(
        &path,
        BootId::generate(),
        HostImmutableConfig::default(),
    )?
    .with_intake_clock(|| 100);
    let (lease, _) = store.acquire_execution_authority()?;
    let rid = ReceiptId::new("work-1")?;
    let worker = SessionId::new("worker")?;
    let key = OperationKey::new("write-once")?;
    store.accept_intake(
        &lease,
        &IntakeDraft {
            receipt_id: rid.clone(),
            kind: IntakeKind::Work,
            root_session_id: "sales".into(),
            scope_key: "home".into(),
            request_key: "quote".into(),
            payload_body: "quote".into(),
            board_task_id: None,
            assignment_id: None,
            operation_key: Some(key.clone()),
            goal_rev: 1,
            priority: 0,
            session_id: Some(worker.clone()),
            initial_status: IntakeStatus::Queued,
            available_at_ms: 100,
            now_ms: 100,
        },
    )?;
    let IntakeClaimOutcome::Claimed(row) = store.claim_intake(
        &lease,
        &IntakeClaimRequest {
            receipt_id: rid.clone(),
            session_id: Some(worker.clone()),
            slot: Some(WorkSlotId::new(0)?),
            submission_id: Some("submission".into()),
            now_ms: 101,
            lease_until_ms: 200,
        },
    )?
    else {
        return Err("missing claim".into());
    };
    let attempt = row.attempt_id.as_ref().ok_or("claimed row attempt_id")?;
    store.bind_intake_execution(
        &lease,
        &rid,
        attempt,
        &worker,
        "submission",
        102,
    )?;
    let digest = ContentDigest::from_bytes(b"quote");
    if point == "before_commit" {
        // Hold a real uncommitted SQL transaction, without adding a production kill switch.
        let db_path = flowy_core::persistence::windows_extended_path(&path);
        #[expect(
            clippy::disallowed_methods,
            reason = "fault injection on the normalized, isolated database path"
        )]
        let mut conn = rusqlite::Connection::open(db_path)?;
        conn.create_scalar_function(
            "flowy_store_writer_version",
            0,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8
                | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
            |_| Ok(i64::from(CURRENT_SCHEMA_VERSION)),
        )?;
        let tx = conn.transaction()?;
        assert_eq!(tx.execute("INSERT INTO external_op_intents(op_key,receipt_id,attempt_id,action_kind,target_summary,args_digest,state,recorded_at_ms,updated_at_ms)
            VALUES(?1,?2,?3,'write','quote.txt',?4,'intent',103,103)",[key.as_str(),rid.as_str(),attempt.as_str(),digest.to_hex().as_str()])?,1);
        return pause_for_parent(root);
    }
    store.record_external_op_intent(
        &lease,
        &ExternalOpIntentDraft {
            op_key: key,
            receipt_id: rid,
            assignment_id: None,
            attempt_id: attempt.clone(),
            action_kind: "write".into(),
            target_summary: "quote.txt".into(),
            args_digest: digest,
            now_ms: 103,
        },
    )?;
    if point == "effect" {
        use std::io::Write;
        let mut file = fs::create_new(root.join("quote.txt"))?;
        file.write_all(b"quote")?;
        file.sync_all()?;
    }
    pause_for_parent(root)
}

#[test]
fn external_intent_crash_recovery() -> TestResult {
    if let (Some(root), Ok(point)) =
        (std::env::var_os(CRASH_ROOT), std::env::var(CRASH_POINT))
    {
        return crash_child(Path::new(&root), &point);
    }
    for point in ["before_commit", "after_commit", "effect"] {
        let root = tempfile::Builder::new().prefix("r10-claim-").tempdir()?;
        let mut cmd = Command::new(std::env::current_exe()?);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        let mut child = CrashChild(
            cmd.args([
                "--exact",
                "external_intent_crash_recovery",
                "--nocapture",
            ])
            .env(CRASH_ROOT, root.path())
            .env(CRASH_POINT, point)
            .spawn()?,
        );
        let start = Instant::now();
        while !fs::exists(root.path().join("paused"))? {
            assert!(
                child.0.try_wait()?.is_none(),
                "child failed before {point}"
            );
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "barrier timeout: {point}"
            );
            std::thread::sleep(Duration::from_millis(15));
        }
        child.0.kill()?;
        assert!(!child.0.wait()?.success());
        let store = RuntimeStore::open(
            root.path().join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )?
        .with_intake_clock(|| 300);
        let (lease, report) = store.acquire_execution_authority()?;
        assert!(report.unclean_prev_host);
        let snapshot = store.query_intake_after_restart(300)?;
        assert_eq!(snapshot.expired_leases.len(), 1);
        let row = &snapshot.expired_leases[0];
        let rid = &row.receipt_id;
        let attempt =
            row.attempt_id.as_ref().ok_or("expired lease attempt_id")?;
        let output = root.path().join("quote.txt");
        assert_eq!(fs::exists(&output)?, point == "effect");
        assert_eq!(
            snapshot.unresolved_external_ops.len(),
            usize::from(point != "before_commit")
        );
        let recovered =
            store.reclaim_expired_lease(&lease, rid, Some(301), 3, 300)?;
        if point == "before_commit" {
            assert_eq!(recovered.status, IntakeStatus::Queued);
        } else {
            assert_eq!(recovered.status, IntakeStatus::NeedsVerification);
            let pending = store.query_intake_after_restart(301)?;
            assert_eq!(pending.unresolved_external_ops.len(), 1);
            let op = &pending.unresolved_external_ops[0];
            assert_eq!(op.state, ExternalOpState::Unknown);
            assert_eq!(op.attempt_id, *attempt);
            assert!(matches!(
                store.claim_intake(
                    &lease,
                    &IntakeClaimRequest {
                        receipt_id: rid.clone(),
                        session_id: row.session_id.clone(),
                        slot: Some(WorkSlotId::new(1)?),
                        submission_id: Some("duplicate".into()),
                        now_ms: 301,
                        lease_until_ms: 500,
                    }
                )?,
                IntakeClaimOutcome::NotClaimable { .. }
            ));
            let state = if fs::exists(&output)? {
                assert_eq!(
                    ContentDigest::from_bytes(&fs::read(&output)?),
                    op.args_digest
                );
                ExternalOpState::Succeeded
            } else {
                ExternalOpState::ConfirmedNotApplied
            };
            let settled = store.settle_external_op(
                &lease,
                &ExternalOpSettleRequest {
                    op_key: op.op_key.clone(),
                    receipt_id: rid.clone(),
                    attempt_id: attempt.clone(),
                    state,
                    remote_id: (state == ExternalOpState::Succeeded)
                        .then(|| "quote.txt".to_owned()),
                    reconciliation_evidence: None,
                    reconciliation_proof: Some(ExternalOpReconciliationProof {
                        source: "local_file_lookup".into(),
                        reference: "quote.txt".into(),
                        summary: format!("{state:?}"),
                    }),
                    now_ms: 302,
                },
            )?;
            assert_eq!(settled.state, state);
            assert_eq!(
                store
                    .query_intake_after_restart(303)?
                    .unresolved_external_ops
                    .len(),
                0
            );
            assert_ne!(
                store
                    .get_intake(rid)?
                    .ok_or("intake after external op settlement")?
                    .status,
                IntakeStatus::Completed
            );
        }
        lease.mark_clean_exit(&store)?;
    }
    Ok(())
}
