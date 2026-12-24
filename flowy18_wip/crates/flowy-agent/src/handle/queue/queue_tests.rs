use std::sync::atomic::AtomicU64;

use super::retry_backoff::{
    check_clock_jump_with_probe, detect_clock_jump_ms, monotonic_now_ms,
};
use super::*;
use crate::config::LlmConfig;
use crate::handle::{AcceptedClaim, CancelToken, SubmissionAttribution};

#[test]
fn monotonic_now_ms_is_nonzero_and_nondecreasing() {
    let first = monotonic_now_ms();
    assert!(first >= 1, "monotonic_now_ms must reserve 0 as sentinel");
    std::thread::sleep(std::time::Duration::from_millis(2));
    let second = monotonic_now_ms();
    assert!(second >= first);
}

#[test]
fn detect_clock_jump_ms_handles_forward_backward_and_below_threshold() {
    // Below 5_000 ms threshold -> None
    assert_eq!(detect_clock_jump_ms(1_000, 2_000, 10_000, 15_999), None);
    assert_eq!(detect_clock_jump_ms(1_000, 2_000, 10_000, 6_001), None);

    // Exact thresholds (+/- 5_000 ms)
    assert_eq!(
        detect_clock_jump_ms(1_000, 2_000, 10_000, 16_000),
        Some(5_000)
    );
    assert_eq!(
        detect_clock_jump_ms(1_000, 2_000, 10_000, 6_000),
        Some(-5_000)
    );

    // Large forward jump (e.g. OS sleep/wake) and backward NTP step
    assert_eq!(
        detect_clock_jump_ms(10_000, 10_500, 100_000, 160_500),
        Some(60_000)
    );
    assert_eq!(
        detect_clock_jump_ms(10_000, 11_000, 100_000, 70_000),
        Some(-31_000)
    );

    // Probe resets drain_sleep_until_ms only when threshold is crossed.
    let deadline = AtomicU64::new(987_654);
    let mut probe = (1_000, 10_000);
    assert_eq!(
        check_clock_jump_with_probe(&mut probe, 2_000, 11_100, &deadline),
        None
    );
    assert_eq!(deadline.load(Ordering::Acquire), 987_654);

    assert_eq!(
        check_clock_jump_with_probe(&mut probe, 2_100, 20_100, &deadline),
        Some(8_900)
    );
    assert_eq!(deadline.load(Ordering::Acquire), 0);

    deadline.store(123_456, Ordering::Release);
    assert_eq!(
        check_clock_jump_with_probe(&mut probe, 3_100, 10_100, &deadline),
        Some(-11_000)
    );
    assert_eq!(deadline.load(Ordering::Acquire), 0);
}

#[test]
fn run_accepted_once_skips_in_process_active_claim_even_when_lease_expired() {
    let root = std::env::temp_dir().join(format!(
        "flowy-queue-active-claim-skip-{}",
        super::super::next_stamp()
    ));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let session_id = handle.create_session().expect("session");

    // Create a receipt whose journal lease already expired in wall-clock
    // time (e.g. OS slept past `expires_at_ms`), while remaining actively
    // claimed in `self.state.active_claims`.
    let queue = AcceptanceQueue::new(root.clone());
    let r1 = queue
        .accept(Some(&session_id), "claimed before sleep", 1_000)
        .expect("accept r1");
    let claimed = queue
        .take(&r1.id, "attempt-live", 1_000, 10)
        .expect("take r1")
        .expect("claimed r1");
    assert_eq!(claimed.attempts, 1);
    assert_eq!(queue.pending().expect("pending").len(), 1);

    // Keep `live[&session_id].status == TurnStatus::Idle` intentionally so
    // only the `active_claims` guard in `run_accepted_once` prevents
    // double-claiming.
    lock(&handle.inner.state.active_claims).insert(
        r1.id.clone(),
        AcceptedClaim {
            receipt_id: r1.id.clone(),
            attempt_id: "attempt-live".into(),
            session_id,
            submission_id: "submission-live".into(),
            attempts: 1,
            expected_task_version: None,
            expected_deliverables: Vec::new(),
            expected_write_paths: Vec::new(),
            dependency_context: None,
            attribution: SubmissionAttribution::default(),
            structured_submission: None,
            heartbeat_cancel: CancelToken::new(),
        },
    );

    assert!(
        handle.run_accepted_once().expect("pump 1").is_none(),
        "in-process active claim must be skipped even when wall-clock lease expired"
    );
    let r1_after = queue.get(&r1.id).expect("get").expect("present");
    assert_eq!(r1_after.attempts, 1, "skip must not bump attempts");
    assert_eq!(r1_after.last_attempt_id.as_deref(), Some("attempt-live"));

    // A peer queued receipt not in `active_claims` must still be claimed.
    let _s2 = handle.create_session().expect("session 2");
    let r2 = handle
        .accept_deferred("free peer prompt")
        .expect("accept r2");
    let run = handle
        .run_accepted_once()
        .expect("pump 2")
        .expect("peer claimed");
    assert_eq!(run.receipt_id, r2.id);

    let r1_final = queue.get(&r1.id).expect("get").expect("present");
    assert_eq!(r1_final.attempts, 1);
    assert_eq!(r1_final.last_attempt_id.as_deref(), Some("attempt-live"));

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pr4_historical_receipt_without_draft_target_keeps_legacy_standard_replay_and_new_intake_stamps_router()
 {
    let root = std::env::temp_dir().join(format!(
        "flowy-pr4-historical-draft-target-{}",
        super::super::next_stamp()
    ));
    let proj_dir = root.join("bound-project");
    std::fs::create_dir_all(&proj_dir).expect("create project dir");
    let proj_dir = std::fs::canonicalize(&proj_dir).expect("canonicalize");

    // 1. Seed a historical pre-PR4 receipt directly in the journal with
    //    `draft_target: None` and no `session_hint`.
    let queue = AcceptanceQueue::new(root.clone());
    let historical = queue
        .accept(None, "historical pre-pr4 prompt", 1_000)
        .expect("seed historical receipt");
    assert!(
        historical.draft_target.is_none(),
        "historical fixture must omit draft_target"
    );

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let hist_run = handle
        .run_accepted_once()
        .expect("drain historical receipt")
        .expect("historical receipt claimed");
    assert_eq!(hist_run.receipt_id, historical.id);
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !handle.session_status(&hist_run.session_id).is_busy(),
        "historical receipt settles",
    );
    let _ = handle.finish_accepted(true).expect("finish historical");
    assert_eq!(
        handle.session_role(&hist_run.session_id),
        SessionRole::Standard,
        "draft_target == None replay fallback must preserve historical Standard semantics instead of silently mutating to Router"
    );

    // 2. New intake via `accept_deferred` with no active session MUST
    //    explicitly stamp `SessionRole::Router` and bound workspace directory.
    handle.set_workspace_for_new_sessions(Some(AgentWorkspace {
        project_id: "proj-new".into(),
        root: proj_dir.clone(),
    }));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("proj-new".into()),
    });
    let new_receipt = handle
        .accept_deferred("new intake stamped router")
        .expect("accept new intake");
    let stamped = new_receipt
        .draft_target
        .as_deref()
        .expect("new accept_deferred intake must stamp draft_target");
    assert_eq!(stamped.role, SessionRole::Router);
    assert_eq!(
        stamped.origin,
        SessionOrigin::Project {
            project_id: Some("proj-new".into()),
        }
    );
    assert_eq!(
        stamped.workspace.as_ref().map(|w| w.root.as_path()),
        Some(proj_dir.as_path())
    );

    // Verify persisted receipt on disk also retains the explicit Router target.
    let persisted = queue
        .get(&new_receipt.id)
        .expect("read journal")
        .expect("persisted receipt");
    assert_eq!(
        persisted.draft_target.as_deref().map(|d| d.role),
        Some(SessionRole::Router)
    );

    let new_run = handle
        .run_accepted_once()
        .expect("drain new intake")
        .expect("new intake claimed");
    assert_eq!(new_run.receipt_id, new_receipt.id);
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !handle.session_status(&new_run.session_id).is_busy(),
        "new router receipt settles",
    );
    let _ = handle.finish_accepted(true).expect("finish new intake");
    assert_eq!(
        handle.session_role(&new_run.session_id),
        SessionRole::Router,
        "newly accepted submission must materialize as SessionRole::Router"
    );
    // FIX-03 contract (replacing pre-A2 permanently project-bound Router):
    // new primary Router stays Home-scoped (`workspace_root == None`), is bound
    // in `router_space.json`, and carries Project scope per-turn inside durable
    // `submission_scopes`.
    assert_eq!(
        handle.primary_router_id().as_deref(),
        Some(new_run.session_id.as_str()),
        "newly materialized cold-start Router must bind as the single primary Router"
    );
    assert_eq!(
        handle.session_bound_workspace(&new_run.session_id),
        None,
        "primary Router must stay Home-scoped rather than permanently binding the first project"
    );
    let sub_key = format!("submission-{:032x}", new_run.submission);
    let persisted_scope = lock(&handle.inner.engine)
        .clone()
        .and_then(|eng| {
            eng.with_session(&new_run.session_id, |rec| {
                rec.submission_scopes.get(&sub_key).cloned()
            })
        })
        .flatten()
        .expect("turn scope must be durably persisted on the primary Router");
    assert_eq!(
        persisted_scope.origin,
        SessionOrigin::Project {
            project_id: Some("proj-new".into()),
        }
    );
    assert_eq!(
        persisted_scope.workspace.as_ref().map(|w| w.root.as_path()),
        Some(crate::resolve_safe_local_dir(&proj_dir).unwrap().as_path())
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pr4_startup_replay_restores_persisted_standard_history_and_settles_inflight_work()
 {
    let root = std::env::temp_dir().join(format!(
        "flowy-pr4-startup-replay-standard-{}",
        super::super::next_stamp()
    ));
    let legacy_id;
    let receipt_id;
    {
        let first = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        legacy_id =
            first.create_home_session().expect("create legacy standard");
        assert_eq!(first.session_role(&legacy_id), SessionRole::Standard);
        first
            .submit_chat(101, "first legacy message")
            .expect("submit initial legacy turn");
        crate::handle::router_tests::common::wait_until(
            std::time::Duration::from_secs(5),
            || !first.session_status(&legacy_id).is_busy(),
            "initial legacy turn settles",
        );
        assert_eq!(first.session_status(&legacy_id), TurnStatus::Completed);

        // Simulate crash while a later legacy turn targeting `legacy_id`
        // was Running and a legacy receipt remained queued.
        let engine_updated_at = lock(&first.inner.engine)
            .as_ref()
            .and_then(|eng| eng.session(&legacy_id))
            .map_or(0, |rec| rec.updated_at);
        let queue = AcceptanceQueue::new(root.clone());
        let r = queue
            .accept(Some(&legacy_id), "queued before crash", 2_000)
            .expect("seed legacy queued receipt");
        receipt_id = r.id;
        drop(first);

        let mut crashed_index =
            super::super::SessionIndex::load(&root).expect("load index");
        let entry = crashed_index
            .sessions
            .iter_mut()
            .find(|s| s.id == legacy_id)
            .expect("legacy session in index");
        entry.status = TurnStatus::Running;
        // Ensure the crashed UI index timestamp strictly succeeds the
        // earlier settled Turn 1 in `history.json` so boot keeps Stopped.
        entry.updated_at =
            entry.updated_at.max(engine_updated_at).saturating_add(1);
        crashed_index
            .save(&root)
            .expect("persist crashed running index");
        let verify_index = super::super::SessionIndex::load(&root)
            .expect("reload crashed index");
        assert_eq!(
            verify_index
                .sessions
                .iter()
                .find(|s| s.id == legacy_id)
                .map(|s| &s.status),
            Some(&TurnStatus::Running)
        );
    }

    // Cold startup replay over the same root.
    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(reopened.session_role(&legacy_id), SessionRole::Standard);
    assert_eq!(
        reopened.session_status(&legacy_id),
        TurnStatus::Stopped,
        "crashed Running status must repair cleanly to Stopped on boot"
    );
    assert!(
        reopened
            .session_lines(&legacy_id)
            .iter()
            .any(|line| matches!(
                line,
                super::super::ChatLine::User { text, .. }
                    if text == "first legacy message"
            )),
        "persisted Standard history must restore intact"
    );

    let run = reopened
        .run_accepted_once()
        .expect("replay queued receipt")
        .expect("legacy receipt claimed");
    assert_eq!(run.receipt_id, receipt_id);
    assert_eq!(run.session_id, legacy_id);
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !reopened.session_status(&legacy_id).is_busy(),
        "replayed legacy receipt settles",
    );
    let gave_up = reopened
        .finish_accepted(true)
        .expect("settle replayed legacy receipt");
    assert!(!gave_up);
    assert_eq!(
        reopened.receipt_state(&receipt_id),
        Some(ReceiptState::Completed)
    );
    assert_eq!(reopened.session_role(&legacy_id), SessionRole::Standard);
    assert!(
        reopened
            .session_lines(&legacy_id)
            .iter()
            .any(|line| matches!(
                line,
                super::super::ChatLine::User { text, .. }
                    if text == "queued before crash"
            )),
        "replayed legacy receipt must settle inside its original Standard session"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn pr4_unavailable_bound_workspace_fails_closed_at_intake_and_drain() {
    let root = std::env::temp_dir().join(format!(
        "flowy-pr4-unavailable-dir-{}",
        super::super::next_stamp()
    ));
    std::fs::create_dir_all(&root).expect("create root");
    let missing_dir = root.join("never-existed");
    let regular_file = root.join("not-a-dir.txt");
    std::fs::write(&regular_file, b"hello").expect("write regular file");

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );

    // 1. Missing directory fails closed at intake (accept_deferred,
    //    accept_deferred_draft, and create_router_project_session).
    handle.set_workspace_for_new_sessions(Some(AgentWorkspace {
        project_id: "missing".into(),
        root: missing_dir.clone(),
    }));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("missing".into()),
    });
    assert_eq!(
        handle.accept_deferred("cannot run in missing dir"),
        Err("project.folder_unavailable")
    );
    assert_eq!(
        handle.accept_deferred_draft(
            "cannot draft in regular file",
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(regular_file)),
            SessionRole::Router,
        ),
        Err("project.folder_unavailable")
    );
    assert_eq!(
        handle.create_router_project_session(AgentWorkspace::for_root(
            missing_dir,
        )),
        Err("project.folder_unavailable")
    );
    assert!(
        handle.pending_acceptances().is_empty(),
        "failed intake must not persist a broken receipt"
    );
    assert!(
        handle.list_sessions().is_empty(),
        "failed project creation must not persist a ghost session"
    );

    // 2. Directory exists at intake, then disappears before drain ->
    //    drain fails closed deterministically without panic or ghost session.
    let ephemeral_dir = root.join("vanishing-workspace");
    std::fs::create_dir_all(&ephemeral_dir).expect("create ephemeral dir");
    handle.set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(
        ephemeral_dir.clone(),
    )));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: None,
    });
    let queued = handle
        .accept_deferred("accepted before folder deleted")
        .expect("accept while folder exists");
    assert_eq!(
        queued.draft_target.as_deref().map(|d| d.role),
        Some(SessionRole::Router)
    );
    std::fs::remove_dir_all(&ephemeral_dir).expect("delete folder");

    assert_eq!(
        handle.run_accepted_once().err(),
        Some("project.folder_unavailable")
    );
    assert!(
        handle.list_sessions().is_empty(),
        "unavailable folder at drain must not create a broken session"
    );
    let settled = handle
        .receipt_by_id(&queued.id)
        .expect("receipt readable after fail-closed drain");
    assert_eq!(
        handle.receipt_state(&queued.id),
        Some(ReceiptState::Dead),
        "unavailable bound folder must settle deterministically as Dead"
    );
    assert_eq!(
        settled.last_error.as_deref(),
        Some("project.folder_unavailable")
    );
    assert!(!settled.needs_verification);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

fn seed_two_roots_with_workers_for_revision_tests(root: &std::path::Path) {
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).expect("create sessions dir");
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-alpha",
            "sessions": [
                {
                    "id": "r-alpha",
                    "title": "Alpha Router",
                    "titled": true,
                    "updated_at": 500,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                },
                {
                    "id": "w-a1",
                    "title": "Alpha Worker 1",
                    "titled": true,
                    "updated_at": 510,
                    "role": "worker",
                    "root_session_id": "r-alpha",
                    "access_mode": "read_only",
                    "active_task_version": 1,
                    "status": {"kind": "completed"},
                    "messages": []
                },
                {
                    "id": "w-a2",
                    "title": "Alpha Worker 2",
                    "titled": true,
                    "updated_at": 520,
                    "role": "worker",
                    "root_session_id": "r-alpha",
                    "access_mode": "read_only",
                    "active_task_version": 1,
                    "status": {"kind": "completed"},
                    "messages": []
                },
                {
                    "id": "r-beta",
                    "title": "Beta Router",
                    "titled": true,
                    "updated_at": 530,
                    "role": "router",
                    "status": {"kind": "idle"},
                    "messages": []
                },
                {
                    "id": "w-b1",
                    "title": "Beta Worker 1",
                    "titled": true,
                    "updated_at": 540,
                    "role": "worker",
                    "root_session_id": "r-beta",
                    "access_mode": "read_only",
                    "active_task_version": 1,
                    "status": {"kind": "completed"},
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");
}

#[test]
fn work_revision_receipt_state_cross_verifies_identity_and_isolates_roots_and_workers()
 {
    let root = std::env::temp_dir().join(format!(
        "flowy-queue-work-rev-cross-verify-{}",
        super::super::next_stamp()
    ));
    seed_two_roots_with_workers_for_revision_tests(&root);
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        handle.inner.worker_ownership("r-alpha", "w-a1"),
        WorkerOwnership::Owned
    );
    assert_eq!(
        handle.inner.worker_ownership("r-alpha", "w-a2"),
        WorkerOwnership::Owned
    );
    assert_eq!(
        handle.inner.worker_ownership("r-beta", "w-a1"),
        WorkerOwnership::Foreign
    );
    assert_eq!(
        handle.inner.worker_ownership("r-beta", "w-b1"),
        WorkerOwnership::Owned
    );
    let queue = AcceptanceQueue::new(root.clone());
    let now = 1_760_000_100_000_u64;

    // 1. Completed production-shaped revision receipt for `(r-alpha, w-a1, req-a1)`.
    let completed = queue
        .accept_strict_with_origin(
            "w-a1",
            "revise alpha 1",
            Some("req-a1"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some("r-alpha".into()),
                dispatch_identity: Some("req:req-a1".into()),
                ..flowy_agent_core::DispatchOrigin::default()
            },
            now,
        )
        .expect("accept completed receipt");
    queue
        .take(&completed.id, "att-a1", now, 60_000)
        .expect("take completed")
        .expect("claimed completed");
    queue
        .complete(&completed.id, "att-a1", now + 1)
        .expect("complete receipt");

    assert_eq!(
        handle.work_revision_receipt_state("r-alpha", "w-a1", "req-a1", None),
        Ok(Some((completed.id.clone(), ReceiptState::Completed)))
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-a1",
            Some(&completed.id),
        ),
        Ok(Some((completed.id.clone(), ReceiptState::Completed)))
    );
    assert!(handle.matches_work_revision_receipt(
        &completed,
        "r-alpha",
        "w-a1",
        "req-a1",
        Some(&completed.id),
    ));

    // Cross-worker (sibling under same root), cross-root, and mismatched
    // request/receipt IDs must all fail closed (`Ok(None)` / `false`).
    assert_eq!(
        handle.work_revision_receipt_state("r-alpha", "w-a2", "req-a1", None),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a2",
            "req-a1",
            Some(&completed.id),
        ),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state("r-beta", "w-a1", "req-a1", None),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-beta",
            "w-a1",
            "req-a1",
            Some(&completed.id),
        ),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-wrong",
            Some(&completed.id),
        ),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-a1",
            Some("rcpt-other"),
        ),
        Ok(None)
    );
    assert!(!handle.matches_work_revision_receipt(
        &completed, "r-alpha", "w-a2", "req-a1", None,
    ));
    assert!(!handle.matches_work_revision_receipt(
        &completed, "r-beta", "w-a1", "req-a1", None,
    ));
    assert!(!handle.matches_work_revision_receipt(
        &completed,
        "r-alpha",
        "w-a1",
        "req-wrong",
        Some(&completed.id),
    ));

    // 2. Legacy `accept_strict` receipt (`router_session_id = None`) matches
    //    only the owning root and never crosses into `r-beta`.
    let legacy = queue
        .accept_strict("w-a1", "legacy revision", Some("req-legacy"), now + 10)
        .expect("accept legacy");
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-legacy",
            None,
        ),
        Ok(Some((legacy.id.clone(), ReceiptState::Queued)))
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-beta",
            "w-a1",
            "req-legacy",
            None,
        ),
        Ok(None)
    );
    assert!(handle.matches_work_revision_receipt(
        &legacy,
        "r-alpha",
        "w-a1",
        "req-legacy",
        None,
    ));
    assert!(!handle.matches_work_revision_receipt(
        &legacy,
        "r-beta",
        "w-a1",
        "req-legacy",
        None,
    ));
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-legacy",
            Some(&legacy.id),
        ),
        Ok(Some((legacy.id.clone(), ReceiptState::Queued)))
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-beta",
            "w-a1",
            "req-legacy",
            Some(&legacy.id),
        ),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a2",
            "req-legacy",
            None,
        ),
        Ok(None)
    );
    let missing_legacy = queue
        .accept_strict(
            "w-missing",
            "missing worker legacy revision",
            Some("req-missing-legacy"),
            now + 15,
        )
        .expect("accept missing worker legacy");
    assert_eq!(
        handle.inner.worker_ownership("r-alpha", "w-missing"),
        WorkerOwnership::Missing
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-missing",
            "req-missing-legacy",
            None,
        ),
        Ok(None)
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-missing",
            "req-missing-legacy",
            Some(&missing_legacy.id),
        ),
        Ok(None)
    );
    assert!(!handle.matches_work_revision_receipt(
        &missing_legacy,
        "r-alpha",
        "w-missing",
        "req-missing-legacy",
        None,
    ));

    // 3. Cancelled receipt excluded by `find_by_dispatch_identity` is still
    //    resolved via bounded engine dispatch index + `AcceptanceQueue::get`.
    let cancelled = queue
        .accept_strict_with_origin(
            "w-a1",
            "cancelled revision",
            Some("req-cancelled"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some("r-alpha".into()),
                dispatch_identity: Some("req:req-cancelled".into()),
                ..flowy_agent_core::DispatchOrigin::default()
            },
            now + 20,
        )
        .expect("accept cancelled");
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    engine
        .record_dispatch_request(
            "r-alpha",
            flowy_agent_core::DispatchRecord {
                request_id: "req-cancelled".into(),
                fingerprint: "fp-cancelled".into(),
                worker_id: "w-a1".into(),
                receipt_id: cancelled.id.clone(),
                origin_message_id: None,
                dispatch_identity: Some("req:req-cancelled".into()),
                created_at_ms: now + 20,
            },
        )
        .expect("record dispatch request");
    assert!(
        queue
            .cancel(&cancelled.id, now + 21)
            .expect("cancel receipt")
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-cancelled",
            None,
        ),
        Ok(Some((cancelled.id, ReceiptState::Cancelled)))
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a2",
            "req-cancelled",
            None,
        ),
        Ok(None)
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn work_revision_receipt_state_surfaces_storage_error_and_recovers() {
    let root = std::env::temp_dir().join(format!(
        "flowy-queue-work-rev-storage-err-{}",
        super::super::next_stamp()
    ));
    seed_two_roots_with_workers_for_revision_tests(&root);
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );

    // Corrupt `runtime.sqlite` after clean boot with no prior receipt DB.
    std::fs::write(root.join("runtime.sqlite"), b"not-a-valid-sqlite-db")
        .expect("write corrupt runtime.sqlite");

    assert_eq!(
        handle.work_revision_receipt_state("r-alpha", "w-a1", "req-err", None),
        Err("notice.session_storage_failed")
    );
    assert_eq!(
        handle.work_revision_receipt_state(
            "r-alpha",
            "w-a1",
            "req-err",
            Some("rcpt-err"),
        ),
        Err("notice.session_storage_failed")
    );

    // Replace corrupt DB with a healthy receipt store and verify recovery.
    std::fs::remove_file(root.join("runtime.sqlite"))
        .expect("remove corrupt runtime.sqlite");
    let queue = AcceptanceQueue::new(root.clone());
    let now = 1_760_000_200_000_u64;
    let recovered = queue
        .accept_strict_with_origin(
            "w-a1",
            "recovered revision",
            Some("req-err"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some("r-alpha".into()),
                dispatch_identity: Some("req:req-err".into()),
                ..flowy_agent_core::DispatchOrigin::default()
            },
            now,
        )
        .expect("accept recovered receipt");
    queue
        .take(&recovered.id, "att-rec", now, 60_000)
        .expect("take recovered")
        .expect("claimed recovered");
    queue
        .complete(&recovered.id, "att-rec", now + 1)
        .expect("complete recovered");

    assert_eq!(
        handle.work_revision_receipt_state("r-alpha", "w-a1", "req-err", None),
        Ok(Some((recovered.id.clone(), ReceiptState::Completed)))
    );
    let by_id = handle.work_revision_receipt_state(
        "r-alpha",
        "w-a1",
        "req-err",
        Some(&recovered.id),
    );
    assert_eq!(by_id, Ok(Some((recovered.id, ReceiptState::Completed))));

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn run_accepted_once_reclaims_safe_isolated_staging_and_blocks_unsafe_effects()
{
    let root = std::env::temp_dir().join(format!(
        "flowy-queue-isolated-staging-retry-{}",
        super::super::next_stamp()
    ));
    let index = flowy_agent_core::SessionIndex {
        active: Some("r-alpha".to_owned()),
        sessions: vec![
            flowy_agent_core::SessionRecord {
                id: "r-alpha".to_owned(),
                title: "Alpha Router".to_owned(),
                titled: true,
                updated_at: 500,
                origin: SessionOrigin::Home,
                role: SessionRole::Router,
                ..flowy_agent_core::SessionRecord::default()
            },
            flowy_agent_core::SessionRecord {
                id: "w-a1".to_owned(),
                title: "Alpha Worker 1".to_owned(),
                titled: true,
                updated_at: 510,
                origin: SessionOrigin::Home,
                role: SessionRole::Worker,
                root_session_id: Some("r-alpha".to_owned()),
                access_mode: flowy_agent_core::WorkAccessMode::ReadWrite,
                active_task_version: Some(1),
                ..flowy_agent_core::SessionRecord::default()
            },
        ],
        ..flowy_agent_core::SessionIndex::default()
    };
    let legacy_path =
        flowy_agent_core::SessionIndex::legacy_history_path(&root);
    std::fs::create_dir_all(legacy_path.parent().expect("sessions dir"))
        .expect("create sessions dir");
    std::fs::write(
        &legacy_path,
        serde_json::to_vec(&index).expect("serialize history"),
    )
    .expect("write history.json");

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let worker_record = lock(&handle.inner.engine)
        .clone()
        .expect("engine")
        .session("w-a1")
        .expect("worker");
    let queue = AcceptanceQueue::new(root.clone());
    let now = now_ms().saturating_sub(1_000);

    let accept_and_enqueue = |req_id: &str, text: &str, at: u64| {
        let receipt = queue
            .accept_strict_with_origin(
                "w-a1",
                text,
                Some(req_id),
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some("r-alpha".to_owned()),
                    dispatch_identity: Some(format!("req:{req_id}")),
                    expected_task_version: Some(1),
                    ..flowy_agent_core::DispatchOrigin::default()
                },
                at,
            )
            .expect("accept worker receipt");
        handle
            .inner
            .state
            .work_pool
            .enqueue_worker(&receipt, &worker_record)
            .expect("enqueue worker intake");
        receipt
    };

    // 1. Negative: real external effect blocks `run_accepted_once` and keeps `pending_effects`.
    let real = accept_and_enqueue("req-real-drain", "real effect", now);
    assert!(
        queue
            .take(&real.id, "att-real-1", now, 60_000)
            .expect("take real")
            .is_some()
    );
    assert!(
        queue
            .record_effect_dispatched(
                &real.id,
                "att-real-1",
                flowy_agent_core::PendingExternalEffect {
                    attempt_id: "att-real-1".to_owned(),
                    call_id: "call-real".to_owned(),
                    tool_name: "write_file".to_owned(),
                    target_summary: "report.md".to_owned(),
                    args_hash: String::new(),
                    isolated_staging: false,
                    outcome: flowy_agent_core::EffectOutcome::Unknown,
                },
                now,
            )
            .expect("dispatch real")
    );
    assert!(
        queue
            .record_effect_settled(
                &real.id,
                "att-real-1",
                "call-real",
                "write_file",
                flowy_agent_core::EffectOutcome::Applied,
                now,
            )
            .expect("settle real")
    );
    assert!(
        queue
            .release(&real.id, "att-real-1", now, 0)
            .expect("release")
    );
    assert_eq!(
        handle.run_accepted_once().err(),
        Some("notice.target_changed_reselect")
    );
    let real_after = queue.get(&real.id).expect("reload real").expect("kept");
    assert_eq!(real_after.attempts, 1);
    assert_eq!(real_after.pending_effects.len(), 1);
    assert!(!real_after.pending_effects[0].isolated_staging);
    assert!(queue.cancel(&real.id, now_ms()).expect("cancel real"));

    // 2. Negative: unobserved isolated staging effect (`Unknown`) stays blocked.
    let unknown =
        accept_and_enqueue("req-unk-drain", "unknown staging", now + 1);
    assert!(
        queue
            .take(&unknown.id, "att-unk-1", now + 1, 60_000)
            .expect("take unknown")
            .is_some()
    );
    assert!(
        queue
            .record_effect_dispatched(
                &unknown.id,
                "att-unk-1",
                flowy_agent_core::PendingExternalEffect {
                    attempt_id: "att-unk-1".to_owned(),
                    call_id: "call-unk".to_owned(),
                    tool_name: "write_file".to_owned(),
                    target_summary: "outputs/export.txt".to_owned(),
                    args_hash: String::new(),
                    isolated_staging: true,
                    outcome: flowy_agent_core::EffectOutcome::Unknown,
                },
                now + 1,
            )
            .expect("dispatch unknown")
    );
    assert!(
        queue
            .release(&unknown.id, "att-unk-1", now + 1, 0)
            .expect("release unknown")
    );
    assert_eq!(
        handle.run_accepted_once().err(),
        Some("notice.target_changed_reselect")
    );
    let unknown_after = queue
        .get(&unknown.id)
        .expect("reload unknown")
        .expect("kept");
    assert_eq!(unknown_after.attempts, 1);
    assert_eq!(unknown_after.pending_effects.len(), 1);
    assert_eq!(
        unknown_after.pending_effects[0].outcome,
        flowy_agent_core::EffectOutcome::Unknown
    );
    assert!(queue.cancel(&unknown.id, now_ms()).expect("cancel unknown"));

    // 3. Positive: safe retryable isolated staging effect is reclaimed by
    //    `run_accepted_once`, and `take_locked` clears the old staging record.
    let staged = accept_and_enqueue("req-stage-drain", "retry export", now + 2);
    assert!(
        queue
            .take(&staged.id, "att-stage-1", now + 2, 60_000)
            .expect("take staged")
            .is_some()
    );
    assert!(
        queue
            .record_effect_dispatched(
                &staged.id,
                "att-stage-1",
                flowy_agent_core::PendingExternalEffect {
                    attempt_id: "att-stage-1".to_owned(),
                    call_id: "call-stage".to_owned(),
                    tool_name: "write_file".to_owned(),
                    target_summary: "outputs/export.txt".to_owned(),
                    args_hash: String::new(),
                    isolated_staging: true,
                    outcome: flowy_agent_core::EffectOutcome::Unknown,
                },
                now + 2,
            )
            .expect("dispatch staged")
    );
    assert!(
        queue
            .record_effect_settled(
                &staged.id,
                "att-stage-1",
                "call-stage",
                "write_file",
                flowy_agent_core::EffectOutcome::Applied,
                now + 2,
            )
            .expect("settle staged")
    );
    assert!(
        queue
            .release(&staged.id, "att-stage-1", now + 2, 0)
            .expect("release staged")
    );
    assert_eq!(
        queue
            .get(&staged.id)
            .expect("reload staged")
            .expect("staged")
            .pending_effects
            .len(),
        1
    );

    let run = handle
        .run_accepted_once()
        .expect("safe isolated staging must drain")
        .expect("staged receipt claimed");
    assert_eq!(run.receipt_id, staged.id);
    assert_eq!(run.session_id, "w-a1");
    assert_ne!(run.attempt_id, "att-stage-1");
    let claimed = queue
        .get(&staged.id)
        .expect("reload claimed staged")
        .expect("present");
    assert_eq!(claimed.attempts, 2);
    assert_eq!(
        claimed.last_attempt_id.as_deref(),
        Some(run.attempt_id.as_str())
    );
    assert!(
        claimed.pending_effects.is_empty(),
        "take_locked must clear prior isolated staging effects once safely reclaimed"
    );
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !handle.session_status("w-a1").is_busy(),
        "reclaimed isolated staging worker settles",
    );
    let _ = handle.finish_accepted(true);

    // 4. Negative: once a worker has a buried `needs_verification` receipt,
    //    subsequent receipts for that worker stay frozen and unexecuted.
    let frozen =
        accept_and_enqueue("req-freeze-drain", "frozen effect", now + 3);
    assert!(
        queue
            .bury_needs_verification(
                &frozen.id,
                "unverified external write",
                now + 3,
            )
            .expect("bury frozen")
    );
    let blocked =
        accept_and_enqueue("req-blocked-drain", "after freeze", now + 4);
    assert!(
        handle
            .run_accepted_once()
            .expect("frozen worker skipped")
            .is_none()
    );
    let blocked_after = queue
        .get(&blocked.id)
        .expect("reload blocked")
        .expect("kept");
    assert_eq!(blocked_after.attempts, 0);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn run_accepted_once_active_verification_block_ignores_cancelled_history_and_isolates_peers()
 {
    let root = std::env::temp_dir().join(format!(
        "flowy-queue-active-verify-noise-{}",
        super::super::next_stamp()
    ));
    let index = flowy_agent_core::SessionIndex {
        active: Some("r-alpha".to_owned()),
        sessions: vec![
            flowy_agent_core::SessionRecord {
                id: "r-alpha".to_owned(),
                title: "Alpha Router".to_owned(),
                titled: true,
                updated_at: 500,
                origin: SessionOrigin::Home,
                role: SessionRole::Router,
                ..flowy_agent_core::SessionRecord::default()
            },
            flowy_agent_core::SessionRecord {
                id: "w-a1".to_owned(),
                title: "Alpha Worker 1".to_owned(),
                titled: true,
                updated_at: 510,
                origin: SessionOrigin::Home,
                role: SessionRole::Worker,
                root_session_id: Some("r-alpha".to_owned()),
                access_mode: flowy_agent_core::WorkAccessMode::ReadOnly,
                active_task_version: Some(1),
                ..flowy_agent_core::SessionRecord::default()
            },
            flowy_agent_core::SessionRecord {
                id: "w-a2".to_owned(),
                title: "Alpha Worker 2".to_owned(),
                titled: true,
                updated_at: 520,
                origin: SessionOrigin::Home,
                role: SessionRole::Worker,
                root_session_id: Some("r-alpha".to_owned()),
                access_mode: flowy_agent_core::WorkAccessMode::ReadOnly,
                active_task_version: Some(1),
                ..flowy_agent_core::SessionRecord::default()
            },
        ],
        ..flowy_agent_core::SessionIndex::default()
    };
    let legacy_path =
        flowy_agent_core::SessionIndex::legacy_history_path(&root);
    std::fs::create_dir_all(legacy_path.parent().expect("sessions dir"))
        .expect("create sessions dir");
    std::fs::write(
        &legacy_path,
        serde_json::to_vec(&index).expect("serialize history"),
    )
    .expect("write history.json");
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    let w_a1 = engine.session("w-a1").expect("w-a1");
    let w_a2 = engine.session("w-a2").expect("w-a2");
    let queue = AcceptanceQueue::new(root.clone());
    let now = now_ms().saturating_sub(1_000);

    for i in 0..30_u64 {
        let noise = queue
            .accept(None, "cancelled history", 1 + i)
            .expect("accept noise");
        assert!(queue.cancel(&noise.id, 1 + i).expect("cancel noise"));
    }

    let enqueue = |worker: &flowy_agent_core::SessionRecord,
                   req_id: &str,
                   text: &str,
                   at: u64| {
        let receipt = queue
            .accept_strict_with_origin(
                &worker.id,
                text,
                Some(req_id),
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some("r-alpha".to_owned()),
                    dispatch_identity: Some(format!("req:{req_id}")),
                    expected_task_version: Some(1),
                    ..flowy_agent_core::DispatchOrigin::default()
                },
                at,
            )
            .expect("accept worker receipt");
        handle
            .inner
            .state
            .work_pool
            .enqueue_worker(&receipt, worker)
            .expect("enqueue worker");
        receipt
    };

    let frozen = enqueue(&w_a1, "req-frozen-noise", "frozen", now);
    assert!(
        queue
            .bury_needs_verification(&frozen.id, "unverified write", now)
            .expect("bury frozen")
    );
    let blocked = enqueue(&w_a1, "req-blocked-noise", "blocked", now + 1);
    let peer = enqueue(&w_a2, "req-peer-noise", "peer runnable", now + 2);

    let run = handle
        .run_accepted_once()
        .expect("drain peer under noise")
        .expect("peer claimed");
    assert_eq!(run.session_id, "w-a2");
    assert_eq!(run.receipt_id, peer.id);
    assert_eq!(
        queue
            .get(&blocked.id)
            .expect("reload blocked")
            .expect("present")
            .attempts,
        0
    );

    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !handle.session_status("w-a2").is_busy(),
        "peer worker settles",
    );
    let _ = handle.finish_accepted(true);

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}
