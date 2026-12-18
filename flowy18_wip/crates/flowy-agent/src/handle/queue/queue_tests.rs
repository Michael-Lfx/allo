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
