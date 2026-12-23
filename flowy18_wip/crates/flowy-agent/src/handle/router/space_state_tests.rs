use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Barrier};

use flowy_agent_core::{
    SessionIndex, SessionOrigin, SessionRecord, SessionRole, SessionWorkspace,
    SubmissionOutcome, TurnState, WorkAccessMode,
    types::{CancelToken, ContentBlock, Message, MessageSource, Role},
};

use super::fast_lane::build_router_dynamic_context_tail;
use super::space_state;
use super::{ChildWorkState, DispatchWorkRequest};
use crate::LlmConfig;
use crate::handle::{
    AgentHandle, ChatHistoryAnchor, ChatHistoryRowKind, ChatLine,
    ChatProjection, FoldSectionOutcome, LiveSessionState,
    PendingFoldResolution, PrimaryRouterStatus, RouterTurnSubmissionContext,
    TurnStatus, lock,
};
use crate::index::AgentWorkspace;

fn unique_temp_dir(label: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-a2-root-fold-{label}-{}-{nanos}-{n}",
        std::process::id()
    ));
    let _ = flowy_core::fs::remove_dir_all(&dir);
    flowy_core::fs::create_dir_all(&dir).unwrap();
    dir
}

fn push_user_line(
    handle: &AgentHandle,
    session_id: &str,
    msg_id: Option<&str>,
    text: &str,
) {
    lock(&handle.inner.state.live)
        .get_mut(session_id)
        .unwrap()
        .projection
        .lines
        .push(ChatLine::User {
            text: text.to_owned(),
            message_id: msg_id.map(str::to_owned),
            submission: None,
        });
}

fn push_assistant_line(
    handle: &AgentHandle,
    session_id: &str,
    msg_id: Option<&str>,
    text: &str,
) {
    lock(&handle.inner.state.live)
        .get_mut(session_id)
        .unwrap()
        .projection
        .lines
        .push(ChatLine::Assistant {
            text: text.to_owned(),
            message_id: msg_id.map(str::to_owned),
        });
}

struct TestWorkerSpec {
    origin: SessionOrigin,
    workspace: Option<AgentWorkspace>,
    status: TurnStatus,
    updated_at: u64,
}

fn insert_test_worker(
    handle: &AgentHandle,
    root_id: &str,
    work_id: &str,
    title: &str,
    spec: TestWorkerSpec,
) {
    let TestWorkerSpec {
        origin,
        workspace,
        status,
        updated_at,
    } = spec;
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .insert_session(SessionRecord {
            id: work_id.to_owned(),
            title: title.to_owned(),
            updated_at,
            origin: origin.clone(),
            workspace: workspace.as_ref().map(|ws| SessionWorkspace {
                root: ws.root.clone(),
            }),
            role: SessionRole::Worker,
            root_session_id: Some(root_id.to_owned()),
            access_mode: WorkAccessMode::ReadWrite,
            status: match status {
                TurnStatus::Running => TurnState::Running,
                TurnStatus::Completed => TurnState::Completed,
                TurnStatus::Stopped => TurnState::Stopped,
                _ => TurnState::Idle,
            },
            ..SessionRecord::default()
        })
        .unwrap();
    lock(&handle.inner.state.live).insert(
        work_id.to_owned(),
        LiveSessionState {
            projection: ChatProjection::new(),
            title: title.to_owned(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status,
            updated_at,
            turn_started_at: None,
            workspace: workspace.clone(),
            origin,
            session_workspace: workspace
                .map(|ws| SessionWorkspace { root: ws.root }),
            heartbeat: None,
            role: SessionRole::Worker,
            root_session_id: Some(root_id.to_owned()),
            access_mode: WorkAccessMode::ReadWrite,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: std::collections::BTreeMap::new(),
            active_dispatch_receipt_id: None,
            last_route_key: None,
            matter_id: None,
            created_in_service_epoch: None,
        },
    );
}

#[test]
fn primary_router_never_retries_a_legacy_pending_title() {
    let dir = unique_temp_dir("primary-title");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let id = handle.ensure_primary_router_session().unwrap();
    let state = &handle.inner.state;
    {
        let mut live = lock(&state.live);
        let session = live.get_mut(&id).unwrap();
        session.title = "手工标题".into();
        session.auto_title_pending = true;
        drop(live);
    }
    assert!(!crate::handle::observer::allows_auto_title(state, &id));
    assert!(crate::handle::observer::allows_auto_title(state, "other"));
    let signal = flowy_agent_core::types::CancelToken::new();
    assert!(
        crate::handle::observer::try_claim_auto_title(state, &id, &signal)
            .is_none()
    );
    {
        let live = lock(&state.live);
        let session = &live[&id];
        assert_eq!(session.title, "手工标题");
        assert_eq!(session.auto_title_attempts, 0);
        assert!(!session.auto_title_in_flight);
        drop(live);
    }
    drop(handle);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn r01_primary_router_empty_restart_dual_window_and_legacy_multi_root() {
    let dir = unique_temp_dir("r01-basic");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert_eq!(handle.primary_router_status(), PrimaryRouterStatus::Unbound);
    assert_eq!(handle.primary_router_id(), None);

    // Failed pre-commit send (empty prompt) leaves zero ghost routers.
    let err =
        handle.submit_primary_router_chat_if_active(1, "   ", None, 0, None);
    assert_eq!(err, Err("notice.prompt_empty"));
    assert!(handle.list_sessions().is_empty());
    assert_eq!(handle.primary_router_id(), None);

    // Concurrent dual-thread ensure on two cloned handles yields one root.
    let barrier = Arc::new(Barrier::new(2));
    let h_a = handle.clone();
    let b_a = Arc::clone(&barrier);
    let t_a = std::thread::spawn(move || {
        b_a.wait();
        h_a.ensure_primary_router_session()
    });
    let h_b = handle.clone();
    let b_b = Arc::clone(&barrier);
    let t_b = std::thread::spawn(move || {
        b_b.wait();
        h_b.ensure_primary_router_session()
    });
    let id_a = t_a.join().unwrap().unwrap();
    let id_b = t_b.join().unwrap().unwrap();
    assert_eq!(id_a, id_b);
    assert_eq!(handle.list_sessions().len(), 1);

    // Cross-handle binding check on the same store root after release, plus
    // normalized-path space-lock serialization & unsafe-lock fail-closed.
    drop(handle);

    // Restart preserves the persisted binding and reuses it across a second
    // independent handle without creating a parallel root.
    let restarted = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert_eq!(
        restarted.primary_router_status(),
        PrimaryRouterStatus::Bound {
            router_id: id_a.clone()
        }
    );
    assert_eq!(restarted.ensure_primary_router_session().unwrap(), id_a);
    assert_eq!(restarted.list_sessions().len(), 1);
    drop(restarted);

    // Persistent sidecar lock file remains on disk after release.
    assert!(flowy_core::fs::is_file(dir.join("router_space.lock")));
    let _ = flowy_core::fs::remove_dir_all(&dir);

    // Unsafe directory occupying router_space.lock in an isolated root fails
    // closed without removing it.
    let unsafe_dir = unique_temp_dir("r01-unsafe-lock-dir");
    let lock_dir = unsafe_dir.join("router_space.lock");
    flowy_core::fs::create_dir(&lock_dir).unwrap();
    let locked_err = space_state::with_space_lock(&unsafe_dir, || ());
    assert_eq!(
        locked_err.unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert!(flowy_core::fs::is_dir(&lock_dir));
    let _ = flowy_core::fs::remove_dir_all(&unsafe_dir);

    // Legacy multi-root dev fixture (>=2 roots, no binding): never claimed or deleted.
    let multi_dir = unique_temp_dir("r01-multi");
    let multi =
        AgentHandle::with_config(multi_dir.clone(), LlmConfig::default());
    let r1 = multi.create_router_session().unwrap();
    let r2 = multi.create_router_session().unwrap();
    let status = multi.primary_router_status();
    let mut expected = vec![r1, r2];
    expected.sort();
    assert_eq!(
        status,
        PrimaryRouterStatus::LegacyMultiRoot { root_ids: expected }
    );
    assert_eq!(multi.primary_router_id(), None);
    assert_eq!(
        multi.ensure_primary_router_session(),
        Err("notice.agent_failed")
    );
    assert_eq!(multi.list_sessions().len(), 2);
    drop(multi);
    let _ = flowy_core::fs::remove_dir_all(&multi_dir);
}

#[test]
fn r02_turn_workspace_scope_isolates_project_switch_on_single_router() {
    let dir = unique_temp_dir("r02-scope");
    let proj_a = dir.join("proj-a");
    let proj_b = dir.join("proj-b");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();
    flowy_core::fs::create_dir_all(&proj_b).unwrap();

    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.ensure_primary_router_session().unwrap();

    space_state::record_turn_workspace_scope(
        &dir,
        &root_id,
        "sub-a",
        space_state::TurnWorkspaceScope {
            origin: SessionOrigin::Project {
                project_id: Some("pa".to_owned()),
            },
            workspace: Some(AgentWorkspace {
                project_id: "pa".to_owned(),
                root: proj_a.clone(),
            }),
        },
    );
    space_state::record_turn_workspace_scope(
        &dir,
        &root_id,
        "sub-b",
        space_state::TurnWorkspaceScope {
            origin: SessionOrigin::Project {
                project_id: Some("pb".to_owned()),
            },
            workspace: Some(AgentWorkspace {
                project_id: "pb".to_owned(),
                root: proj_b.clone(),
            }),
        },
    );

    let res_a = handle
        .inner
        .dispatch_work_from_router(
            &root_id,
            DispatchWorkRequest {
                title: Some("Task A".to_owned()),
                brief: "Inspect project A".to_owned(),
                caller_submission_id: Some("sub-a".to_owned()),
                ..DispatchWorkRequest::default()
            },
        )
        .unwrap();
    let res_b = handle
        .inner
        .dispatch_work_from_router(
            &root_id,
            DispatchWorkRequest {
                title: Some("Task B".to_owned()),
                brief: "Inspect project B".to_owned(),
                caller_submission_id: Some("sub-b".to_owned()),
                ..DispatchWorkRequest::default()
            },
        )
        .unwrap();

    let live = lock(&handle.inner.state.live);
    // Windows may expand the temp directory's 8.3 alias during dispatch.
    // Compare existing directories, keeping each worker bound to its own project.
    for (work_id, expected) in
        [(&res_a.work_id, proj_a), (&res_b.work_id, proj_b)]
    {
        let actual = live
            .get(work_id)
            .and_then(LiveSessionState::bound_workspace_root)
            .expect("project worker must have a workspace");
        assert_eq!(
            flowy_core::fs::canonicalize(actual).unwrap(),
            flowy_core::fs::canonicalize(expected).unwrap(),
            "wrong workspace for {work_id}"
        );
    }
    assert_eq!(
        live.get(&root_id).map(|s| &s.origin),
        Some(&SessionOrigin::Home)
    );
    drop(live);
    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn r04_r05_fold_section_idempotent_storage_fail_closed_and_pending_settlement()
{
    let dir = unique_temp_dir("r04-r05");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let root_id = handle.create_router_session().unwrap();

    // Empty section cannot fold.
    assert!(!handle.fold_state(&root_id).can_fold);
    assert_eq!(
        handle.request_fold_section(&root_id),
        Ok(FoldSectionOutcome::EmptySection)
    );

    // Worker sessions are rejected.
    insert_test_worker(
        &handle,
        &root_id,
        "w-busy",
        "Background",
        TestWorkerSpec {
            origin: SessionOrigin::Home,
            workspace: None,
            status: TurnStatus::Running,
            updated_at: 10,
        },
    );
    assert_eq!(
        handle.request_fold_section("w-busy"),
        Err("notice.agent_failed")
    );

    // Add T1; busy child Worker does NOT block folding the idle Router.
    push_user_line(&handle, &root_id, Some("m1"), "hello one");
    push_assistant_line(&handle, &root_id, Some("a1"), "reply one");
    assert!(handle.fold_state(&root_id).can_fold);
    let first = handle.request_fold_section(&root_id).unwrap();
    let FoldSectionOutcome::Folded { boundary } = first else {
        panic!("expected immediate fold, got {first:?}");
    };
    assert_eq!(boundary.end_turn_id, "m1");
    assert_eq!(boundary.end_turn_index, 0);

    // Duplicate fold on same tail is idempotent and does not add a second boundary.
    assert!(!handle.fold_state(&root_id).can_fold);
    assert_eq!(
        handle.request_fold_section(&root_id),
        Ok(FoldSectionOutcome::EmptySection)
    );
    assert_eq!(handle.fold_state(&root_id).boundaries.len(), 1);

    // Streaming T2 schedules a pending fold intent; when T2 completes and T3
    // arrives, boundary stays strictly at T2 (never swallows T3).
    push_user_line(&handle, &root_id, Some("m2"), "streaming two");
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Running;
    let scheduled = handle.request_fold_section(&root_id).unwrap();
    assert!(matches!(
        scheduled,
        FoldSectionOutcome::ScheduledForActiveTurn { ref intent }
            if intent.target_turn_id == "m2"
    ));
    // T2 finishes completed; T3 added before explicit reconciliation runs.
    // `fold_state` is strictly read-only and must leave `pending` untouched.
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&root_id).unwrap();
        rec.submission_outcomes
            .insert("m2".to_owned(), SubmissionOutcome::Completed);
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Completed;
    push_user_line(&handle, &root_id, Some("m3"), "fresh three");
    assert!(handle.fold_state(&root_id).pending.is_some());
    let reconcile_engine = lock(&handle.inner.engine).clone().unwrap();
    assert!(
        space_state::reconcile_pending_fold(
            &handle.inner.state,
            &reconcile_engine,
            &root_id,
        )
        .unwrap()
    );
    let settled = handle.fold_state(&root_id);
    assert!(settled.pending.is_none());
    assert_eq!(settled.boundaries.len(), 2);
    assert_eq!(settled.boundaries[1].end_turn_id, "m2");
    assert_eq!(
        settled.last_resolution,
        Some(PendingFoldResolution::Folded {
            target_turn_id: "m2".to_owned()
        })
    );
    assert!(settled.can_fold);

    // Pending fold on T3 that gets aborted/cancelled creates NO boundary.
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Running;
    assert!(matches!(
        handle.request_fold_section(&root_id),
        Ok(FoldSectionOutcome::ScheduledForActiveTurn { .. })
    ));
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&root_id).unwrap();
        rec.submission_outcomes
            .insert("m3".to_owned(), SubmissionOutcome::Aborted);
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Stopped;
    assert!(handle.fold_state(&root_id).pending.is_some());
    assert!(
        space_state::reconcile_pending_fold(
            &handle.inner.state,
            &reconcile_engine,
            &root_id,
        )
        .unwrap()
    );
    let cancelled = handle.fold_state(&root_id);
    assert_eq!(cancelled.boundaries.len(), 2);
    assert_eq!(
        cancelled.last_resolution,
        Some(PendingFoldResolution::Cancelled {
            target_turn_id: "m3".to_owned()
        })
    );

    // Pending fold on T3 that fails creates NO boundary and reports Failed.
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Running;
    assert!(matches!(
        handle.request_fold_section(&root_id),
        Ok(FoldSectionOutcome::ScheduledForActiveTurn { .. })
    ));
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&root_id).unwrap();
        rec.submission_outcomes.insert(
            "m3".to_owned(),
            SubmissionOutcome::Failed {
                message: "boom".to_owned(),
            },
        );
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Error {
        message: "boom".to_owned(),
    };
    assert!(handle.fold_state(&root_id).pending.is_some());
    assert!(
        space_state::reconcile_pending_fold(
            &handle.inner.state,
            &reconcile_engine,
            &root_id,
        )
        .unwrap()
    );
    let failed = handle.fold_state(&root_id);
    assert_eq!(failed.boundaries.len(), 2);
    assert_eq!(
        failed.last_resolution,
        Some(PendingFoldResolution::Failed {
            target_turn_id: "m3".to_owned()
        })
    );

    // Dynamic context tail stays byte-identical and omits raw folded text.
    let tail = build_router_dynamic_context_tail(
        &handle.inner,
        &root_id,
        false,
        &RouterTurnSubmissionContext::default(),
        None,
    )
    .unwrap();
    assert!(tail.contains("[FoldedHistoryBoundary: 2 section(s) folded"));
    assert!(!tail.contains("hello one"));
    assert!(!tail.contains("streaming two"));

    // Corrupt / future min_reader_version fails closed without overwriting.
    let state_path = space_state::space_state_path(&dir);
    let future_bytes =
        br#"{"schema_version":9,"min_reader_version":9,"primary_router_id":"x"}"#;
    flowy_core::fs::write(&state_path, future_bytes).unwrap();
    assert_eq!(
        handle.request_fold_section(&root_id),
        Err("notice.session_storage_failed")
    );
    assert_eq!(flowy_core::fs::read(&state_path).unwrap(), future_bytes);

    let corrupt_bytes = b"{not-valid-json";
    flowy_core::fs::write(&state_path, corrupt_bytes).unwrap();
    assert_eq!(
        handle.request_fold_section(&root_id),
        Err("notice.session_storage_failed")
    );
    assert_eq!(flowy_core::fs::read(&state_path).unwrap(), corrupt_bytes);

    // Directory blocking router_space.json fails closed.
    flowy_core::fs::remove_file(&state_path).unwrap();
    flowy_core::fs::create_dir(&state_path).unwrap();
    assert_eq!(
        handle.request_fold_section(&root_id),
        Err("notice.session_storage_failed")
    );
    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn d08_search_precise_separates_works_messages_folds_and_redacts_secrets() {
    let dir = unique_temp_dir("d08-search");
    let ext_ws = dir.join("client-alpha");
    flowy_core::fs::create_dir_all(&ext_ws).unwrap();
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let root_id = handle.create_router_session().unwrap();

    // Two identically titled Works under the same root.
    insert_test_worker(
        &handle,
        &root_id,
        "w-1",
        "Qinghe Quote",
        TestWorkerSpec {
            origin: SessionOrigin::Project {
                project_id: Some("alpha".to_owned()),
            },
            workspace: Some(AgentWorkspace {
                project_id: "alpha".to_owned(),
                root: ext_ws.clone(),
            }),
            status: TurnStatus::Running,
            updated_at: 200,
        },
    );
    insert_test_worker(
        &handle,
        &root_id,
        "w-2",
        "Qinghe Quote",
        TestWorkerSpec {
            origin: SessionOrigin::Home,
            workspace: Some(AgentWorkspace {
                project_id: String::new(),
                root: dir.join("sessions/workspaces/w-2"),
            }),
            status: TurnStatus::Completed,
            updated_at: 100,
        },
    );

    // Two matching messages in the same session (one folded, one unfolded),
    // one secret, one internal control prefix, and one engine SystemEvent.
    push_user_line(&handle, &root_id, Some("m1"), "budget token alpha");
    push_assistant_line(&handle, &root_id, Some("a1"), "alpha folded reply");
    let _ = handle.request_fold_section(&root_id).unwrap();
    push_user_line(
        &handle,
        &root_id,
        Some("m-internal"),
        "[WorkEventBatch] alpha hidden batch",
    );
    push_user_line(
        &handle,
        &root_id,
        Some("m-sys"),
        "alpha hidden system event",
    );
    push_user_line(
        &handle,
        &root_id,
        Some("m2"),
        "alpha secret api_key=sk-supersecretvalue99999",
    );
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&root_id).unwrap();
        rec.messages.push(Message {
            id: "m-sys".to_owned(),
            role: Role::User,
            content: vec![ContentBlock::Text {
                text: "alpha hidden system event".to_owned(),
            }],
            source: MessageSource::SystemEvent {
                event_kind: "batch".to_owned(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        engine.insert_session(rec).unwrap();
    }

    // Both identically named works appear separately; Home sandbox path stays None.
    let by_title = handle.search_precise("Qinghe Quote", 10, 10, &[]);
    assert_eq!(by_title.works.len(), 2);
    assert_eq!(by_title.works[0].work_id, "w-1");
    assert_eq!(by_title.works[0].workspace_root, Some(ext_ws));
    assert_eq!(by_title.works[1].work_id, "w-2");
    assert_eq!(by_title.works[1].workspace_root, None);

    // Localized state label query matches Running work only.
    let labels = [(ChildWorkState::Running, "运行中")];
    let by_state = handle.search_precise("运行中 Qinghe", 10, 10, &labels);
    assert_eq!(by_state.works.len(), 1);
    assert_eq!(by_state.works[0].work_id, "w-1");

    // Empty query returns works sorted by updated_at desc and 0 messages.
    let empty = handle.search_precise("   ", 10, 10, &labels);
    assert_eq!(empty.works.len(), 2);
    assert!(
        empty.messages.is_empty(),
        "empty query must return 0 messages, got {:?}",
        empty.messages
    );

    // Messages separate m1, a1 (folded under m1) and m2 (unfolded), hide internal/system.
    let by_msg = handle.search_precise("alpha", 10, 10, &[]);
    let ids: Vec<&str> = by_msg
        .messages
        .iter()
        .map(|m| m.message_id.as_str())
        .collect();
    assert!(ids.contains(&"m1"));
    assert!(ids.contains(&"a1"));
    assert!(ids.contains(&"m2"));
    assert!(!ids.contains(&"m-internal"));
    assert!(!ids.contains(&"m-sys"));
    let a1 = by_msg
        .messages
        .iter()
        .find(|m| m.message_id == "a1")
        .unwrap();
    assert!(a1.in_folded_section);
    assert_eq!(a1.fold_boundary_id.as_deref(), Some("m1"));
    assert_eq!(a1.row_kind, ChatHistoryRowKind::Assistant);
    assert_eq!(
        a1.anchor,
        ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::Assistant),
            id: "a1".to_owned(),
        }
    );
    let m2 = by_msg
        .messages
        .iter()
        .find(|m| m.message_id == "m2")
        .unwrap();
    assert!(!m2.in_folded_section);
    assert_eq!(m2.fold_boundary_id, None);
    assert!(!m2.snippet.contains("sk-supersecretvalue99999"));

    // Secret literal itself never matches.
    let by_secret =
        handle.search_precise("sk-supersecretvalue99999", 10, 10, &[]);
    assert!(
        by_secret.messages.is_empty(),
        "secret literal must not match messages: {:?}",
        by_secret.messages
    );
    assert!(
        by_secret.works.is_empty(),
        "secret literal must not match works: {:?}",
        by_secret.works
    );

    // Legacy search_sessions remains intact and still folds to root_id.
    let legacy = handle.search_sessions("alpha", 10);
    assert_eq!(legacy.len(), 1);
    assert_eq!(legacy[0].session_id, root_id);

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn r06_thousand_turn_fold_preserves_exact_order_and_boundary_tags() {
    let dir = unique_temp_dir("r06-1k");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let root_id = handle.create_router_session().unwrap();
    for idx in 0..1_000_usize {
        let uid = format!("u-{idx:04}");
        let aid = format!("a-{idx:04}");
        push_user_line(&handle, &root_id, Some(&uid), "repeated needle");
        push_assistant_line(&handle, &root_id, Some(&aid), "ack");
        if idx == 499 {
            let folded = handle.request_fold_section(&root_id).unwrap();
            assert!(matches!(folded, FoldSectionOutcome::Folded { .. }));
        }
    }
    let state = handle.fold_state(&root_id);
    assert_eq!(state.boundaries.len(), 1);
    assert_eq!(state.boundaries[0].end_turn_id, "u-0499");
    assert_eq!(state.boundaries[0].end_turn_index, 499);

    let hits = handle.search_precise("repeated needle", 0, 2_000, &[]);
    assert_eq!(hits.messages.len(), 1_000);
    let folded_count = hits
        .messages
        .iter()
        .filter(|m| {
            m.in_folded_section
                && m.fold_boundary_id.as_deref() == Some("u-0499")
        })
        .count();
    assert_eq!(folded_count, 500);
    let last_folded = hits
        .messages
        .iter()
        .find(|m| m.message_id == "u-0499")
        .unwrap();
    assert!(last_folded.in_folded_section);
    assert_eq!(last_folded.turn_index, 499);
    let first_live = hits
        .messages
        .iter()
        .find(|m| m.message_id == "u-0500")
        .unwrap();
    assert!(!first_live.in_folded_section);
    assert_eq!(first_live.turn_index, 500);

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn r03_r07_pending_lock_token_and_active_router_disk_guards() {
    let dir = unique_temp_dir("r03-r07-guards");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();

    // Pending fold stays unresolved when `submission_outcomes` is absent or
    // `active_turn_is_internal` is true; outbound boundary advances fail-closed.
    push_user_line(&handle, &root_id, Some("m1"), "one");
    handle.request_fold_section(&root_id).unwrap();
    push_user_line(&handle, &root_id, Some("m2"), "two");
    {
        let mut rec = engine.session(&root_id).unwrap();
        rec.messages.push(Message {
            id: "m2".to_owned(),
            role: Role::User,
            content: vec![ContentBlock::text("two")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Running;
    assert!(matches!(
        handle.request_fold_section(&root_id).unwrap(),
        FoldSectionOutcome::ScheduledForActiveTurn { .. }
    ));
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .status = TurnStatus::Completed;
    {
        let mut rec = engine.session(&root_id).unwrap();
        rec.status = TurnState::Completed;
        engine.insert_session(rec).unwrap();
    }
    assert!(
        !space_state::reconcile_pending_fold(
            &handle.inner.state,
            &engine,
            &root_id,
        )
        .unwrap()
    );
    assert!(handle.fold_state(&root_id).pending.is_some());
    assert_eq!(
        space_state::resolve_outbound_fold_boundary(&dir, &root_id).unwrap(),
        Some("m2".to_owned())
    );
    {
        let mut rec = engine.session(&root_id).unwrap();
        rec.submission_outcomes
            .insert("m2".to_owned(), SubmissionOutcome::Completed);
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .active_turn_is_internal = true;
    assert!(
        !space_state::reconcile_pending_fold(
            &handle.inner.state,
            &engine,
            &root_id,
        )
        .unwrap()
    );
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .unwrap()
        .active_turn_is_internal = false;
    assert!(
        space_state::reconcile_pending_fold(
            &handle.inner.state,
            &engine,
            &root_id,
        )
        .unwrap()
    );
    assert_eq!(handle.fold_state(&root_id).boundaries.len(), 2);

    // Unloaded engine session (`engine_status == None`) retains `pending`.
    let state_path = space_state::space_state_path(&dir);
    let unloaded_doc = serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "min_reader_version": 1,
        "folds": {
            "unloaded-router": {
                "pending": {
                    "target_turn_id": "u0",
                    "target_turn_index": 0,
                    "requested_at_ms": 1
                }
            }
        }
    }))
    .unwrap();
    flowy_core::fs::write(&state_path, &unloaded_doc).unwrap();
    assert!(
        !space_state::reconcile_pending_fold(
            &handle.inner.state,
            &engine,
            "unloaded-router",
        )
        .unwrap()
    );
    let saved: serde_json::Value =
        serde_json::from_slice(&flowy_core::fs::read(&state_path).unwrap())
            .unwrap();
    assert!(saved["folds"]["unloaded-router"]["pending"].is_object());

    // Persistent OS sidecar `router_space.lock` is never unlinked on release
    // and immediately reuses leftover legacy lock files without any 30s wait.
    let lock_path = dir.join("router_space.lock");
    space_state::with_space_lock(&dir, || ()).unwrap();
    assert!(flowy_core::fs::is_file(&lock_path));
    flowy_core::fs::write(&lock_path, b"pid=999999;nonce=legacy-leftover\n")
        .unwrap();
    space_state::with_space_lock(&dir, || ()).unwrap();
    assert!(flowy_core::fs::is_file(&lock_path));
    assert_eq!(
        flowy_core::fs::read(&lock_path).unwrap(),
        b"pid=999999;nonce=legacy-leftover\n"
    );

    // `active_router_exists_on_disk` accepts only active non-archived Routers.
    assert!(space_state::active_router_exists_on_disk(&dir, &root_id));
    let worker_log = SessionIndex::session_log_path(&dir, "w-disk");
    flowy_core::fs::create_dir_all(worker_log.parent().unwrap()).unwrap();
    flowy_core::fs::write(
        &worker_log,
        b"{\"op\":\"snapshot\",\"record\":{\"role\":\"worker\"}}\n",
    )
    .unwrap();
    assert!(!space_state::active_router_exists_on_disk(&dir, "w-disk"));
    let std_log = SessionIndex::session_log_path(&dir, "s-disk");
    flowy_core::fs::write(&std_log, b"{\"op\":\"snapshot\",\"record\":{}}\n")
        .unwrap();
    assert!(!space_state::active_router_exists_on_disk(&dir, "s-disk"));
    let patched_arch = SessionIndex::session_log_path(&dir, "r-patched-arch");
    flowy_core::fs::write(
        &patched_arch,
        b"{\"op\":\"snapshot\",\"record\":{\"role\":\"router\"}}\n{\"op\":\"metadata_patch\",\"record\":{\"role\":\"router\",\"archived\":true}}\n",
    )
    .unwrap();
    assert!(!space_state::active_router_exists_on_disk(
        &dir,
        "r-patched-arch"
    ));
    let only_arch = SessionIndex::archived_session_log_path(&dir, "r-arch");
    flowy_core::fs::create_dir_all(only_arch.parent().unwrap()).unwrap();
    flowy_core::fs::write(
        &only_arch,
        b"{\"op\":\"snapshot\",\"record\":{\"role\":\"router\"}}\n",
    )
    .unwrap();
    assert!(!space_state::active_router_exists_on_disk(&dir, "r-arch"));

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn r04_r08_home_scope_override_and_bounded_empty_search() {
    let dir = unique_temp_dir("r04-r08-guards");
    let proj_a = dir.join("proj-a");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.create_router_session().unwrap();

    // Empty-query bounded pre-selection (> work_limit + 16) keeps newest top N.
    for idx in 0..22_u64 {
        let wid = format!("w-{idx:02}");
        let title = format!("Work {idx:02}");
        insert_test_worker(
            &handle,
            &root_id,
            &wid,
            &title,
            TestWorkerSpec {
                origin: SessionOrigin::Home,
                workspace: None,
                status: TurnStatus::Completed,
                updated_at: 100 + idx,
            },
        );
    }
    let top = handle.search_precise("   ", 2, 0, &[]);
    let top_ids: Vec<&str> =
        top.works.iter().map(|w| w.work_id.as_str()).collect();
    assert_eq!(top_ids, vec!["w-21", "w-20"]);
    assert!(
        top.messages.is_empty(),
        "empty query must not return messages: {:?}",
        top.messages
    );

    // Explicit `Home` turn scope overrides a `Project`-bound parent Router.
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&root_id).unwrap();
        rec.origin = SessionOrigin::Project {
            project_id: Some("pa".to_owned()),
        };
        rec.workspace = Some(SessionWorkspace {
            root: proj_a.clone(),
        });
        engine.insert_session(rec).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&root_id)
        .map(|session| {
            session.origin = SessionOrigin::Project {
                project_id: Some("pa".to_owned()),
            };
            session.workspace = Some(AgentWorkspace {
                project_id: "pa".to_owned(),
                root: proj_a.clone(),
            });
            session.session_workspace = Some(SessionWorkspace {
                root: proj_a.clone(),
            });
        })
        .unwrap();
    space_state::record_turn_workspace_scope(
        &dir,
        &root_id,
        "sub-home",
        space_state::TurnWorkspaceScope {
            origin: SessionOrigin::Home,
            workspace: None,
        },
    );
    let res = handle
        .inner
        .dispatch_work_from_router(
            &root_id,
            DispatchWorkRequest {
                title: Some("Home Task".to_owned()),
                brief: "Run in isolated Home sandbox".to_owned(),
                caller_submission_id: Some("sub-home".to_owned()),
                ..DispatchWorkRequest::default()
            },
        )
        .unwrap();
    let live = lock(&handle.inner.state.live);
    let worker = live.get(&res.work_id).unwrap();
    assert_eq!(worker.origin, SessionOrigin::Home);
    assert!(worker.workspace.is_none());
    assert_ne!(worker.bound_workspace_root(), Some(proj_a));
    drop(live);

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn persistent_sidecar_lock_enforces_cross_handle_exclusion_and_never_unlinks() {
    use std::io::Write as _;
    use std::sync::atomic::AtomicUsize;
    use std::time::{Duration, SystemTime};

    // 1. Dual-handle OS exclusive lock proof (explicitly exercises
    //    `open_regular_reader` + `File::try_lock()` on the active OS):
    //    holding guard A blocks independent handle B (`TimedOut`), dropping A
    //    leaves the sidecar file intact, and handle B immediately acquires it.
    let dir = unique_temp_dir("sidecar-dual-handle");
    let lock_path = dir.join("router_space.lock");
    let guard_a = space_state::acquire_file_lock_with_budget_for_test(
        &dir,
        1,
        Duration::from_millis(1),
    )
    .expect("first OS sidecar lock must succeed");
    assert!(flowy_core::fs::is_file(&lock_path));

    let err_b = space_state::acquire_file_lock_with_budget_for_test(
        &dir,
        3,
        Duration::from_millis(5),
    )
    .expect_err("second independent handle must block/timeout while guard A holds OS lock");
    assert_eq!(err_b.kind(), std::io::ErrorKind::TimedOut);

    drop(guard_a);
    assert!(
        flowy_core::fs::is_file(&lock_path),
        "persistent sidecar lock file must never be unlinked on Drop"
    );
    let guard_b = space_state::acquire_file_lock_with_budget_for_test(
        &dir,
        1,
        Duration::from_millis(1),
    )
    .expect(
        "second handle must immediately acquire OS lock after guard A drops",
    );
    drop(guard_b);
    assert!(flowy_core::fs::is_file(&lock_path));
    let _ = flowy_core::fs::remove_dir_all(&dir);

    // 2. Leftover legacy lock files (both fresh mtime=now and old mtime=now-60s)
    //    are reclaimed immediately with zero 30s stale wait.
    let leftover_dir = unique_temp_dir("sidecar-leftover");
    let leftover_lock = leftover_dir.join("router_space.lock");
    {
        let mut stale = flowy_core::fs::create_new(&leftover_lock).unwrap();
        stale
            .write_all(b"pid=1;nonce=fresh-crash-leftover\n")
            .unwrap();
        stale.flush().unwrap();
    }
    space_state::with_file_lock_bypass_root_mutex_for_test(
        &leftover_dir,
        || (),
    )
    .expect(
        "fresh leftover lock file with no live OS holder must lock immediately",
    );
    assert!(flowy_core::fs::is_file(&leftover_lock));
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true);
        let old = flowy_core::fs::open_with(&leftover_lock, &opts).unwrap();
        old.set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }
    space_state::with_file_lock_bypass_root_mutex_for_test(
        &leftover_dir,
        || (),
    )
    .expect(
        "aged leftover lock file with no live OS holder must lock immediately",
    );
    assert!(flowy_core::fs::is_file(&leftover_lock));
    let _ = flowy_core::fs::remove_dir_all(&leftover_dir);

    // 3. Deterministic barrier interleaving matching the former stale-unlink
    //    race (Peer B enters critical section over a leftover lock file;
    //    Peer A & Peer C bypass `ROOT_MUTEXES` to simulate external processes):
    //    Peer C cannot penetrate while Peer B holds the OS lock, and multi-peer
    //    read-modify-write preserves strict mutual exclusion with zero lost writes.
    let race_dir = unique_temp_dir("sidecar-race-exclusion");
    let race_lock = race_dir.join("router_space.lock");
    let counter_path = race_dir.join("shared_counter.txt");
    flowy_core::fs::write(&counter_path, b"0").unwrap();
    {
        let mut stale = flowy_core::fs::create_new(&race_lock).unwrap();
        stale.write_all(b"pid=1;nonce=stale-old\n").unwrap();
        stale.flush().unwrap();
        stale
            .set_modified(SystemTime::now() - Duration::from_secs(60))
            .unwrap();
    }

    let b_entered = Arc::new(Barrier::new(2));
    let c_blocked_done = Arc::new(Barrier::new(2));
    let b_released = Arc::new(Barrier::new(2));
    let active_holders = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));

    let dir_b = race_dir.clone();
    let counter_b = counter_path.clone();
    let active_b = Arc::clone(&active_holders);
    let max_b = Arc::clone(&max_concurrent);
    let b_entered_b = Arc::clone(&b_entered);
    let c_blocked_b = Arc::clone(&c_blocked_done);
    let b_released_b = Arc::clone(&b_released);
    let peer_b = std::thread::spawn(move || {
        space_state::with_file_lock_bypass_root_mutex_for_test(&dir_b, || {
            let cur = active_b.fetch_add(1, Ordering::SeqCst) + 1;
            max_b.fetch_max(cur, Ordering::SeqCst);
            let val: usize = flowy_core::fs::read_to_string(&counter_b)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            b_entered_b.wait();
            c_blocked_b.wait();
            flowy_core::fs::write(&counter_b, format!("{}", val + 1)).unwrap();
            active_b.fetch_sub(1, Ordering::SeqCst);
        })
        .unwrap();
        b_released_b.wait();
    });

    let dir_c = race_dir.clone();
    let counter_c = counter_path.clone();
    let active_c = Arc::clone(&active_holders);
    let max_c = Arc::clone(&max_concurrent);
    let b_entered_c = Arc::clone(&b_entered);
    let c_blocked_c = Arc::clone(&c_blocked_done);
    let b_released_c = Arc::clone(&b_released);
    let peer_c = std::thread::spawn(move || {
        b_entered_c.wait();
        // While Peer B holds the OS lock, Peer C must be blocked (`TimedOut`).
        let blocked = space_state::acquire_file_lock_with_budget_for_test(
            &dir_c,
            3,
            Duration::from_millis(5),
        );
        assert_eq!(
            blocked.unwrap_err().kind(),
            std::io::ErrorKind::TimedOut,
            "Peer C must never penetrate Peer B's OS sidecar critical section"
        );
        c_blocked_c.wait();
        b_released_c.wait();
        space_state::with_file_lock_bypass_root_mutex_for_test(&dir_c, || {
            let cur = active_c.fetch_add(1, Ordering::SeqCst) + 1;
            max_c.fetch_max(cur, Ordering::SeqCst);
            let val: usize = flowy_core::fs::read_to_string(&counter_c)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            flowy_core::fs::write(&counter_c, format!("{}", val + 1)).unwrap();
            active_c.fetch_sub(1, Ordering::SeqCst);
        })
        .unwrap();
    });

    peer_b.join().unwrap();
    peer_c.join().unwrap();
    assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
    assert_eq!(
        flowy_core::fs::read_to_string(&counter_path)
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap(),
        2
    );

    // 4-peer concurrent storm (bypassing `ROOT_MUTEXES`): 4 peers x 5 increments
    // = 20 additional increments -> 22 total, max_concurrent == 1, sidecar stays.
    let storm_start = Arc::new(Barrier::new(4));
    let mut handles = Vec::with_capacity(4);
    for _ in 0..4 {
        let d = race_dir.clone();
        let c = counter_path.clone();
        let start = Arc::clone(&storm_start);
        let active = Arc::clone(&active_holders);
        let max = Arc::clone(&max_concurrent);
        handles.push(std::thread::spawn(move || {
            start.wait();
            for _ in 0..5 {
                space_state::with_file_lock_bypass_root_mutex_for_test(
                    &d,
                    || {
                        let cur = active.fetch_add(1, Ordering::SeqCst) + 1;
                        max.fetch_max(cur, Ordering::SeqCst);
                        let val: usize = flowy_core::fs::read_to_string(&c)
                            .unwrap()
                            .trim()
                            .parse()
                            .unwrap();
                        flowy_core::fs::write(&c, format!("{}", val + 1))
                            .unwrap();
                        active.fetch_sub(1, Ordering::SeqCst);
                    },
                )
                .unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        max_concurrent.load(Ordering::SeqCst),
        1,
        "OS sidecar lock must preserve strict mutual exclusion across all simulated processes"
    );
    assert_eq!(
        flowy_core::fs::read_to_string(&counter_path)
            .unwrap()
            .trim()
            .parse::<usize>()
            .unwrap(),
        22,
        "concurrent read-modify-write must suffer zero lost updates"
    );
    assert!(
        flowy_core::fs::is_file(&race_lock),
        "persistent sidecar lock file must remain intact after concurrent storm"
    );

    // 4. External deletion & unsafe directory replacement fail-closed checks.
    flowy_core::fs::remove_file(&race_lock).unwrap();
    space_state::with_file_lock_bypass_root_mutex_for_test(&race_dir, || ())
        .expect("externally removed sidecar must be safely recreated");
    assert!(flowy_core::fs::is_file(&race_lock));

    flowy_core::fs::remove_file(&race_lock).unwrap();
    flowy_core::fs::create_dir(&race_lock).unwrap();
    let dir_err = space_state::with_file_lock_bypass_root_mutex_for_test(
        &race_dir,
        || (),
    );
    assert_eq!(
        dir_err.unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput,
        "directory occupying router_space.lock must fail closed"
    );
    assert!(flowy_core::fs::is_dir(&race_lock));

    #[cfg(unix)]
    {
        flowy_core::fs::remove_dir(&race_lock).unwrap();
        let target = race_dir.join("outside.txt");
        flowy_core::fs::write(&target, b"keep").unwrap();
        std::os::unix::fs::symlink(&target, &race_lock).unwrap();
        let link_err = space_state::with_file_lock_bypass_root_mutex_for_test(
            &race_dir,
            || (),
        );
        assert_eq!(
            link_err.unwrap_err().kind(),
            std::io::ErrorKind::InvalidInput,
            "symlink occupying router_space.lock must fail closed"
        );
        assert!(flowy_core::fs::is_symlink(&race_lock));
        assert_eq!(flowy_core::fs::read(&target).unwrap(), b"keep");
    }

    let _ = flowy_core::fs::remove_dir_all(&race_dir);
}

#[test]
fn fix03_archived_primary_router_is_never_reactivated_by_submit_or_ensure() {
    let dir = unique_temp_dir("fix03-archived-root");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let first = handle
        .ensure_primary_router_session()
        .expect("bind first primary router");
    handle
        .set_session_archived(&first, true)
        .expect("archive first primary router");
    assert_eq!(handle.primary_router_status(), PrimaryRouterStatus::Unbound);

    // Neither ensure_primary_router_session nor submit_primary_router_chat_if_active
    // may reactivate or re-bind the archived root.
    let second = handle
        .submit_primary_router_chat_if_active(
            42,
            "fresh turn after archiving old primary router",
            None,
            handle.context_generation(),
            None,
        )
        .expect("submit should create a fresh active primary router");
    assert_ne!(
        second, first,
        "archived primary router must never be reactivated"
    );
    assert_eq!(handle.primary_router_id(), Some(second.clone()));
    let sessions = handle.list_sessions();
    assert!(
        sessions.iter().any(|s| s.id == first && s.archived),
        "original archived root must remain archived and untouched"
    );
    assert!(
        sessions.iter().any(|s| s.id == second && !s.archived),
        "new primary router must be active"
    );

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_dual_window_concurrent_first_send_and_cold_start_drain_create_single_primary_router()
 {
    // 1. Two independent handles on the same store_root concurrently submitting
    //    their first primary-Router turns converge on strictly one primary Router.
    let dir = unique_temp_dir("fix03-dual-win-submit");
    let proj_a = dir.join("proj-a");
    let proj_b = dir.join("proj-b");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();
    flowy_core::fs::create_dir_all(&proj_b).unwrap();

    let h1 = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let h2 = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let barrier = Arc::new(Barrier::new(2));

    let b1 = Arc::clone(&barrier);
    let pa = proj_a;
    let t1 = std::thread::spawn(move || {
        let g = h1.context_generation();
        b1.wait();
        let res = h1.submit_primary_router_chat_if_active(
            0x301,
            "window 1 first message",
            None,
            g,
            Some(AgentWorkspace::for_root(pa)),
        );
        (h1, res)
    });
    let b2 = Arc::clone(&barrier);
    let pb = proj_b;
    let t2 = std::thread::spawn(move || {
        let g = h2.context_generation();
        b2.wait();
        let res = h2.submit_primary_router_chat_if_active(
            0x302,
            "window 2 first message",
            None,
            g,
            Some(AgentWorkspace::for_root(pb)),
        );
        (h2, res)
    });
    let (h1, r1) = t1.join().unwrap();
    let (h2, r2) = t2.join().unwrap();
    let winning_id = match (&r1, &r2) {
        (
            Ok(id),
            Err("notice.agent_busy" | "notice.session_storage_failed"),
        )
        | (
            Err("notice.agent_busy" | "notice.session_storage_failed"),
            Ok(id),
        ) => id.clone(),
        (Ok(a), Ok(b)) => {
            assert_eq!(a, b, "concurrent windows must never bind two routers");
            a.clone()
        }
        other => {
            panic!("unexpected dual-window first submit result: {other:?}")
        }
    };
    drop(h1);
    drop(h2);

    let reopened = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let sessions = reopened.list_sessions();
    assert_eq!(
        sessions.len(),
        1,
        "dual-window concurrent first send must leave strictly one Router on disk"
    );
    assert_eq!(sessions[0].id, winning_id);
    assert_eq!(reopened.primary_router_id(), Some(winning_id));
    assert_eq!(
        sessions[0].workspace_root, None,
        "primary Router created during dual-window send must stay Home-scoped"
    );
    drop(reopened);
    let _ = flowy_core::fs::remove_dir_all(&dir);

    // 2. Two independent handles concurrently draining cold-start Router drafts
    //    must also converge on strictly one primary Router without spawning a 2nd.
    let dir2 = unique_temp_dir("fix03-dual-win-drain");
    let p_a = dir2.join("proj-a");
    let p_b = dir2.join("proj-b");
    flowy_core::fs::create_dir_all(&p_a).unwrap();
    flowy_core::fs::create_dir_all(&p_b).unwrap();

    let w1 = AgentHandle::with_config(dir2.clone(), LlmConfig::default());
    let w2 = AgentHandle::with_config(dir2.clone(), LlmConfig::default());
    // Under single execution host authority, the unauthorized second handle
    // fails closed instead of accepting or draining cold-start drafts.
    assert_eq!(
        w2.accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cold win 2 denied".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(p_b.clone())),
            SessionRole::Router,
        ),
        Err("notice.session_storage_failed")
    );
    assert!(w2.run_accepted_once().is_err());
    drop(w2);

    let _rcpt1 = w1
        .accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cold win 1".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(p_a)),
            SessionRole::Router,
        )
        .expect("accept win 1 draft");
    let _rcpt2 = w1
        .accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cold win 2".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(p_b)),
            SessionRole::Router,
        )
        .expect("accept win 2 draft");

    let w1_b = w1.clone();
    let bar2 = Arc::new(Barrier::new(2));
    let bar2_a = Arc::clone(&bar2);
    let d1 = std::thread::spawn(move || {
        bar2_a.wait();
        let res = w1.run_accepted_once();
        (w1, res)
    });
    let bar2_b = Arc::clone(&bar2);
    let d2 = std::thread::spawn(move || {
        bar2_b.wait();
        let res = w1_b.run_accepted_once();
        (w1_b, res)
    });
    let (w1, dr1) = d1.join().unwrap();
    let (w1_b, dr2) = d2.join().unwrap();
    assert!(
        dr1.is_ok() && dr2.is_ok(),
        "concurrent cold-start drain must either claim cleanly or release busy without burying: {dr1:?} / {dr2:?}"
    );
    drop(w1);
    drop(w1_b);

    let check = AgentHandle::with_config(dir2.clone(), LlmConfig::default());
    assert_eq!(
        check.list_sessions().len(),
        1,
        "concurrent dual-window cold-start drain must create strictly one primary Router"
    );
    assert_eq!(
        check.primary_router_id(),
        Some(check.list_sessions()[0].id.clone())
    );
    assert_eq!(check.list_sessions()[0].workspace_root, None);
    drop(check);
    let _ = flowy_core::fs::remove_dir_all(&dir2);
}

#[test]
fn fix03_first_cold_start_precommit_failure_rolls_back_router_and_binding() {
    let dir = unique_temp_dir("fix03-precommit-rollback");
    let proj_a = dir.join("proj-a");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();

    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let receipt = handle
        .accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cancel before bind".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(proj_a)),
            SessionRole::Router,
        )
        .expect("accept cold draft");

    // Cancel receipt right between primary Router creation and `queue.bind`
    // so `queue.bind` returns `Ok(false)` (pre-commit failure!).
    let cancel_root = dir.clone();
    *lock(&handle.inner.state.before_accepted_bind_hook) =
        Some(Arc::new(move |rid: &str| {
            let q = flowy_agent_core::AcceptanceQueue::new(cancel_root.clone());
            let _ = q.cancel(rid, crate::handle::now_ms());
        }));
    let run = handle
        .run_accepted_once()
        .expect("superseded bind returns Ok(None)");
    assert!(run.is_none());
    assert!(
        handle.list_sessions().is_empty(),
        "pre-commit bind failure must roll back freshly created primary Router"
    );
    assert_eq!(
        handle.primary_router_id(),
        None,
        "pre-commit bind failure must roll back router_space.json primary_router_id"
    );
    assert_eq!(
        handle.receipt_state(&receipt.id),
        Some(flowy_agent_core::ReceiptState::Cancelled)
    );

    // Also verify fresh handle reload observes zero ghost sessions and zero binding.
    drop(handle);
    let reloaded = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert!(reloaded.list_sessions().is_empty());
    assert_eq!(reloaded.primary_router_id(), None);
    drop(reloaded);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_cross_window_archived_root_project_switch_and_same_name_never_reactivate()
 {
    let dir = unique_temp_dir("fix03-cross-win-archived");
    let proj_a = dir.join("same-name-a");
    let proj_b = dir.join("same-name-b");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();
    flowy_core::fs::create_dir_all(&proj_b).unwrap();

    // Window A creates & binds primary Router r1, then hands off execution
    // authority so Window B opens with stale live state of r1 before Window A
    // archives r1 on disk.
    let win_a = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let r1 = win_a
        .ensure_primary_router_session()
        .expect("bind primary router r1");
    win_a.rename_session(&r1, "Shared Topic").expect("name r1");
    win_a
        .inner
        .state
        .work_pool
        .release_execution_authority_on_drop();
    let win_b = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert_eq!(win_b.primary_router_id(), Some(r1.clone()));

    // Window A archives r1 on disk; Window B still holds stale live state.
    win_a
        .set_session_archived(&r1, true)
        .expect("archive r1 in Window A");

    // 1. Direct send targeting archived r1 from Window B MUST fail closed.
    assert_eq!(
        win_b.submit_primary_router_chat_if_active(
            0x311,
            "must not reactivate archived r1",
            Some(&r1),
            win_b.context_generation(),
            Some(AgentWorkspace::for_root(proj_a)),
        ),
        Err("notice.target_archived")
    );
    assert_eq!(
        win_b.accept_deferred_router(&r1, "must not defer onto archived r1"),
        Err("notice.target_archived")
    );

    // 2. Switching project / sending unbound from Window B MUST NOT reactivate r1;
    //    it creates a brand-new active primary Router r2 != r1.
    let r2 = win_b
        .submit_primary_router_chat_if_active(
            0x312,
            "project B after r1 archived",
            None,
            win_b.context_generation(),
            Some(AgentWorkspace::for_root(proj_b)),
        )
        .expect("unbound send should bind fresh active router r2");
    assert_ne!(
        r2, r1,
        "cross-window project switch must never reactivate archived root r1"
    );
    assert_eq!(win_b.primary_router_id(), Some(r2.clone()));

    // 3. Even renaming r2 to the exact same title and restarting preserves r1 archived.
    win_b
        .rename_session(&r2, "Shared Topic")
        .expect("same-name r2");
    drop(win_a);
    drop(win_b);

    let restarted = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert_eq!(restarted.primary_router_id(), Some(r2.clone()));
    let sessions = restarted.list_sessions();
    assert!(sessions.iter().any(|s| s.id == r1 && s.archived));
    assert!(sessions.iter().any(|s| s.id == r2 && !s.archived));
    drop(restarted);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_deleted_strict_target_cancels_and_legacy_multi_root_fails_closed_untouched()
 {
    // 1. Deleted strict target Router cancels cleanly without spawning a Home fallback.
    let dir_del = unique_temp_dir("fix03-deleted-strict");
    let handle =
        AgentHandle::with_config(dir_del.clone(), LlmConfig::default());
    let doomed = handle
        .create_router_session()
        .expect("create target router");
    let strict_rcpt = handle
        .accept_deferred_router(&doomed, "strict prompt for deleted router")
        .expect("accept strict router receipt");
    handle
        .delete_session(&doomed)
        .expect("delete target router before drain");
    assert!(handle.list_sessions().is_empty());

    let run = handle
        .run_accepted_once()
        .expect("deleted strict target should cancel cleanly");
    assert!(run.is_none());
    assert_eq!(
        handle.receipt_state(&strict_rcpt.id),
        Some(flowy_agent_core::ReceiptState::Cancelled),
        "deleted strict target receipt must cancel instead of falling back to Home"
    );
    assert!(
        handle.list_sessions().is_empty(),
        "cancelling deleted strict target must not spawn a fallback Home Router"
    );
    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir_del);

    // 2. Legacy multi-root (>=2 active roots, no primary binding) fails closed
    //    on cold-start Router draft drain without claiming, splicing, or deleting roots.
    let dir_multi = unique_temp_dir("fix03-legacy-multi-drain");
    let multi =
        AgentHandle::with_config(dir_multi.clone(), LlmConfig::default());
    let r1 = multi.create_router_session().expect("legacy r1");
    let r2 = multi.create_router_session().expect("legacy r2");
    assert!(matches!(
        multi.primary_router_status(),
        PrimaryRouterStatus::LegacyMultiRoot { .. }
    ));

    let draft_rcpt = multi
        .accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cold draft on multi-root".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Home,
            None,
            SessionRole::Router,
        )
        .expect("accept cold draft");
    let err = multi.run_accepted_once().expect_err(
        "legacy multi-root must fail closed on unbound Router drain",
    );
    assert_eq!(err, "notice.agent_failed");
    assert_eq!(
        multi.list_sessions().len(),
        2,
        "legacy multi-root drain must not spawn a 3rd Router or delete existing roots"
    );
    let ids: Vec<String> =
        multi.list_sessions().into_iter().map(|s| s.id).collect();
    assert!(ids.contains(&r1) && ids.contains(&r2));
    assert_eq!(
        multi.primary_router_id(),
        None,
        "legacy multi-root must not be silently claimed"
    );
    assert_eq!(
        multi.receipt_state(&draft_rcpt.id),
        Some(flowy_agent_core::ReceiptState::Dead)
    );
    drop(multi);
    let _ = flowy_core::fs::remove_dir_all(&dir_multi);
}

#[test]
fn fix03_restart_replay_and_duplicate_submission_preserve_single_home_root_and_scope()
 {
    let dir = unique_temp_dir("fix03-restart-dedup");
    let proj_a = dir.join("proj-a");
    let proj_b = dir.join("proj-b");
    flowy_core::fs::create_dir_all(&proj_a).unwrap();
    flowy_core::fs::create_dir_all(&proj_b).unwrap();
    let canon_a = crate::resolve_safe_local_dir(&proj_a).unwrap();

    // Accept cold-start Project A draft, then restart before drain.
    let rcpt_id = {
        let first = AgentHandle::with_config(dir.clone(), LlmConfig::default());
        let rcpt = first
            .accept_cold_start_draft_submission(
                flowy_agent_core::PromptSubmission {
                    text: "restart replay A".into(),
                    ..flowy_agent_core::PromptSubmission::default()
                },
                SessionOrigin::Project {
                    project_id: Some("pa".into()),
                },
                Some(AgentWorkspace {
                    project_id: "pa".into(),
                    root: proj_a,
                }),
                SessionRole::Router,
            )
            .expect("accept before restart");
        assert!(first.list_sessions().is_empty());
        rcpt.id
    };

    // Reopen fresh handle, drain receipt, verify single Home primary Router +
    // persisted Project A turn scope, then submit duplicate submission_id twice.
    let reopened = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let run = reopened
        .run_accepted_once()
        .expect("drain after restart")
        .expect("claimed");
    assert_eq!(run.receipt_id, rcpt_id);
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !reopened.session_status(&run.session_id).is_busy(),
        "replayed turn settles",
    );
    let _ = reopened.finish_accepted(true).expect("finish");

    assert_eq!(reopened.list_sessions().len(), 1);
    assert_eq!(
        reopened.primary_router_id().as_deref(),
        Some(run.session_id.as_str())
    );
    assert_eq!(reopened.session_bound_workspace(&run.session_id), None);

    let replay_sub_key = format!("submission-{:032x}", run.submission);
    let engine = lock(&reopened.inner.engine).clone().unwrap();
    let scope_a = engine
        .with_session(&run.session_id, |rec| {
            rec.submission_scopes.get(&replay_sub_key).cloned()
        })
        .flatten()
        .expect("replayed Project A turn scope persisted");
    assert_eq!(
        scope_a.workspace.as_ref().map(|w| w.root.as_path()),
        Some(canon_a.as_path())
    );

    // Duplicate submission ID on primary Router is idempotent (single user msg, single root).
    let g = reopened.context_generation();
    let s1 = reopened
        .submit_primary_router_chat_if_active(
            0x399,
            "dedup prompt B",
            None,
            g,
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("first submit");
    let s2 = reopened
        .submit_primary_router_chat_if_active(
            0x399,
            "dedup prompt B",
            None,
            g,
            Some(AgentWorkspace::for_root(proj_b)),
        )
        .expect("duplicate submit returns same session");
    assert_eq!(s1, run.session_id);
    assert_eq!(s2, run.session_id);
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !reopened.session_status(&run.session_id).is_busy(),
        "dedup turn settles",
    );
    let dedup_count = reopened
        .session_lines(&run.session_id)
        .iter()
        .filter(|l| matches!(l, ChatLine::User { text, .. } if text == "dedup prompt B"))
        .count();
    assert_eq!(
        dedup_count, 1,
        "duplicate submission must execute strictly once"
    );
    assert_eq!(reopened.list_sessions().len(), 1);

    drop(reopened);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_rollback_refuses_to_wipe_live_committed_primary_router_and_archive_rename_fails_closed()
 {
    let dir = unique_temp_dir("fix03-rollback-and-archive-guard");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());

    // 1. Prepare a fresh primary Router, commit a real user turn onto it (simulating
    //    a concurrent UI send arriving between prepare and rollback), then invoke
    //    `rollback_primary_router_locked`: MUST refuse to delete the live Router
    //    or clear `router_space.json` binding!
    let eng = lock(&handle.inner.engine).clone().expect("engine ready");
    let mut prepared = {
        let dispatch = lock(&handle.inner.state.dispatch);
        let prep = handle
            .inner
            .prepare_primary_router_locked(&eng, false, true, true)
            .expect("prepare fresh primary router");
        drop(dispatch);
        prep
    };
    assert!(prepared.created_fresh);
    let rid = prepared.router_id.clone();

    // Simulate a non-cooperating writer (bypassing the primary transaction
    // lease) to isolate the live/in-memory rollback refusal below. The
    // cooperating cross-window path is covered by
    // `fix03_primary_transaction_lease_serializes_cross_handle_commit_and_rollback`.
    drop(prepared.space_lease.take());
    let ctx_gen = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0x3a01,
            "concurrent committed prompt",
            Some(&rid),
            ctx_gen,
            None,
        )
        .expect("concurrent send commits onto prepared primary router");
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !handle.session_status(&rid).is_busy()
                && eng
                    .session(&rid)
                    .is_some_and(|rec| !rec.messages.is_empty())
        },
        "concurrent turn commits onto prepared primary router",
    );

    {
        let dispatch = lock(&handle.inner.state.dispatch);
        handle.inner.rollback_primary_router_locked(&eng, &prepared);
        drop(dispatch);
    }
    drop(prepared);

    assert_eq!(
        handle.primary_router_id().as_deref(),
        Some(rid.as_str()),
        "rollback MUST NOT unbind a primary router that already has committed turns"
    );
    let surviving = eng.session(&rid).expect(
        "rollback MUST NOT delete a primary router with committed turns",
    );
    assert!(
        !surviving.messages.is_empty(),
        "committed messages must survive aborted concurrent rollback"
    );

    // 2. Simulate the cross-window archive rename-before-metadata-patch window:
    //    move `sessions/<rid>.jsonl` to `sessions/archive/<rid>.jsonl` WITHOUT
    //    appending `MetadataPatch { archived: true }` yet -> `router_archived_on_disk`
    //    MUST still return `true` immediately in O(1), preventing reactivation!
    let active_log =
        flowy_agent_core::SessionIndex::session_log_path(&dir, &rid);
    let archived_log =
        flowy_agent_core::SessionIndex::archived_session_log_path(&dir, &rid);
    flowy_core::fs::create_dir_all(archived_log.parent().unwrap()).unwrap();
    flowy_core::fs::rename(&active_log, &archived_log).unwrap();
    assert!(
        super::space_state::router_archived_on_disk(&dir, &rid),
        "archive rename-before-patch window MUST fail closed (`true`) without reading JSONL"
    );
    assert_eq!(
        handle.primary_router_id(),
        None,
        "stale window must never reactivate a primary router moved into sessions/archive"
    );

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_rollback_disk_probe_detects_append_message_from_other_handle() {
    let dir = unique_temp_dir("fix03-cross-handle-rollback");
    let h1 = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let eng = lock(&h1.inner.engine).clone().expect("engine ready");
    let mut prepared = {
        let dispatch = lock(&h1.inner.state.dispatch);
        let prep = h1
            .inner
            .prepare_primary_router_locked(&eng, false, true, true)
            .expect("prepare fresh primary router");
        drop(dispatch);
        prep
    };
    assert!(prepared.created_fresh);
    let rid = prepared.router_id.clone();

    // A second independent handle sharing the same store commits the first
    // user turn. Only its JSONL log (`append_message` + metadata patch) is
    // visible to the first handle, whose in-memory engine/live state is empty.
    // Release both the transaction lease and execution authority here to simulate
    // a replacement host that took over the store before h1's stale rollback
    // runs; this test isolates the disk activity probe and rollback refusal.
    drop(prepared.space_lease.take());
    h1.inner
        .state
        .work_pool
        .release_execution_authority_on_drop();
    let h2 = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let ctx_gen = h2.context_generation();
    h2.submit_primary_router_chat_if_active(
        0x3a02,
        "cross-handle committed prompt",
        Some(&rid),
        ctx_gen,
        None,
    )
    .expect("other handle commits onto prepared primary router");
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !h2.session_status(&rid).is_busy()
                && h2.session_lines(&rid).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::User { text, .. }
                            if text == "cross-handle committed prompt"
                    )
                })
        },
        "other handle turn settles and is readable",
    );
    let log_path = flowy_agent_core::SessionIndex::session_log_path(&dir, &rid);
    let log_text = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        log_text.contains("\"op\":\"append_message\""),
        "sanity: real persisted message uses append_message op"
    );

    {
        let dispatch = lock(&h1.inner.state.dispatch);
        h1.inner.rollback_primary_router_locked(&eng, &prepared);
        drop(dispatch);
    }
    drop(prepared);

    assert_eq!(
        h1.primary_router_id().as_deref(),
        Some(rid.as_str()),
        "rollback must keep binding when another handle committed a message to disk"
    );
    let surviving = eng
        .session(&rid)
        .expect("prepared router must not be removed from h1 engine");
    assert!(
        !surviving.messages.is_empty()
            || h2
                .session_lines(&rid)
                .iter()
                .any(|line| { matches!(line, ChatLine::User { .. }) }),
        "committed cross-handle history must remain readable"
    );
    drop(h2);
    drop(h1);
    let reloaded = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    assert!(
        reloaded.session_lines(&rid).iter().any(|line| {
            matches!(
                line,
                ChatLine::User { text, .. }
                    if text == "cross-handle committed prompt"
            )
        }),
        "reopened store must still contain the other handle's committed turn"
    );
    drop(reloaded);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_primary_transaction_lease_serializes_cross_handle_commit_and_rollback()
{
    let dir = unique_temp_dir("fix03-primary-tx-lease");
    let h1 = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let eng = lock(&h1.inner.engine).clone().expect("engine ready");
    let prepared = {
        let dispatch = lock(&h1.inner.state.dispatch);
        let prep = h1
            .inner
            .prepare_primary_router_locked(&eng, false, true, true)
            .expect("prepare fresh primary router");
        drop(dispatch);
        prep
    };
    assert!(prepared.created_fresh);
    let rid = prepared.router_id.clone();
    assert!(
        prepared.space_lease.is_some(),
        "prepared fresh Router must carry the cross-process transaction lease"
    );
    // Hand off execution authority while keeping `prepared.space_lease` held so
    // the successor host exercises `router_space.lock` serialization directly.
    h1.inner
        .state
        .work_pool
        .release_execution_authority_on_drop();
    let h2 = AgentHandle::with_config(dir.clone(), LlmConfig::default());

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let generation = h2.context_generation();
        started_tx.send(()).unwrap();
        let result = h2.submit_primary_router_chat_if_active(
            0x3a03,
            "lease-serialized committed prompt",
            None,
            generation,
            None,
        );
        done_tx.send((h2, result)).unwrap();
    });
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("writer thread started");
    if let Ok((_early_h2, early_result)) =
        done_rx.recv_timeout(std::time::Duration::from_millis(200))
    {
        panic!(
            "second handle must wait while h1 holds the primary transaction lease; returned early: {early_result:?}"
        );
    }

    // Roll back and physically remove the fresh Router while h2 is blocked on
    // the lease, then release the lease by dropping prepared.
    {
        let dispatch = lock(&h1.inner.state.dispatch);
        h1.inner.rollback_primary_router_locked(&eng, &prepared);
        drop(dispatch);
    }
    assert_eq!(h1.primary_router_id(), None);
    drop(prepared);
    assert_eq!(h1.primary_router_id(), None);

    let (h2, result) = done_rx
        .recv_timeout(std::time::Duration::from_secs(8))
        .expect("writer resumes after lease release");
    let committed_id =
        result.expect("writer commits after h1 rollback completes");
    writer.join().expect("writer thread joins");
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !h2.session_status(&committed_id).is_busy()
                && h2.session_lines(&committed_id).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::User { text, .. }
                            if text == "lease-serialized committed prompt"
                    )
                })
        },
        "lease-serialized message persisted",
    );
    drop(h2);
    drop(h1);
    let reloaded = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let sessions = reloaded.list_sessions();
    assert_eq!(sessions.len(), 1, "exactly one primary Router remains");
    let persisted = reloaded.session_lines(&committed_id);
    assert!(
        persisted.iter().any(|line| matches!(
            line,
            ChatLine::User { text, .. }
                if text == "lease-serialized committed prompt"
        )),
        "message committed after rollback must survive reload; rid={rid}, committed_id={committed_id}"
    );
    drop(reloaded);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_bound_primary_submit_reconciles_pending_fold_under_held_lease() {
    let dir = unique_temp_dir("fix03-bound-pending-fold");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let rid = handle
        .ensure_primary_router_session()
        .expect("bind primary router");
    push_user_line(&handle, &rid, Some("m-pending"), "streaming pending fold");
    lock(&handle.inner.state.live)
        .get_mut(&rid)
        .expect("primary live")
        .status = TurnStatus::Running;
    let scheduled = handle.request_fold_section(&rid).unwrap();
    assert!(
        matches!(
            scheduled,
            FoldSectionOutcome::ScheduledForActiveTurn { ref intent }
                if intent.target_turn_id == "m-pending"
        ),
        "expected pending fold while primary is running, got {scheduled:?}"
    );
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut record = engine.session(&rid).unwrap();
        record
            .submission_outcomes
            .insert("m-pending".to_owned(), SubmissionOutcome::Completed);
        engine.insert_session(record).unwrap();
    }
    lock(&handle.inner.state.live)
        .get_mut(&rid)
        .expect("primary live")
        .status = TurnStatus::Completed;
    let generation = handle.context_generation();
    let submitted = handle
        .submit_primary_router_chat_if_active(
            0x3a05,
            "submitted while pending fold is reconcilable",
            Some(&rid),
            generation,
            None,
        )
        .expect("bound primary submission must not self-deadlock on pending fold reconcile");
    assert_eq!(submitted, rid);
    let doc = space_state::load_space_doc(&dir).unwrap();
    let fold = doc.folds.get(&rid).expect("fold entry remains");
    assert!(
        fold.pending.is_none(),
        "bound fast path must promote the settled pending fold under its held lease: {fold:?}"
    );
    assert!(matches!(
        fold.last_resolution,
        Some(crate::handle::router::space_state::PendingFoldResolutionDoc::Folded {
            ..
        })
    ));
    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_ui_submit_waits_for_primary_lease_before_taking_dispatch() {
    let dir = unique_temp_dir("fix03-ui-lease-order");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let held = space_state::acquire_primary_transaction_lease(&dir)
        .expect("hold primary transaction lease");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let worker_handle = handle.clone();
    let worker = std::thread::spawn(move || {
        let generation = worker_handle.context_generation();
        started_tx.send(()).unwrap();
        let result = worker_handle.submit_primary_router_chat_if_active(
            0x3a06,
            "ui waiting behind autonomous lease",
            None,
            generation,
            None,
        );
        done_tx.send((worker_handle, result)).unwrap();
    });
    started_rx
        .recv_timeout(std::time::Duration::from_secs(5))
        .expect("UI worker started");
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert!(
        done_rx
            .recv_timeout(std::time::Duration::from_millis(50))
            .is_err(),
        "UI submit should still be waiting for the held lease"
    );
    {
        let dispatch = handle
            .inner
            .state
            .dispatch
            .try_lock()
            .unwrap_or_else(|_| {
                panic!(
                    "lease waiter must not hold dispatch while an autonomous drain holding the lease needs it"
                )
            });
        drop(dispatch);
    }
    drop(held);
    let (worker_handle, result) = done_rx
        .recv_timeout(std::time::Duration::from_secs(8))
        .expect("UI submit resumes after lease release");
    let sid = result.expect("UI submit succeeds once lease is released");
    worker.join().expect("UI worker joins");
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !worker_handle.session_status(&sid).is_busy()
                && worker_handle.session_lines(&sid).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::User { text, .. }
                            if text == "ui waiting behind autonomous lease"
                    )
                })
        },
        "UI submission persisted after lease wait without dispatch inversion",
    );
    drop(worker_handle);
    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_non_primary_project_router_deferred_receipt_drains_beside_home_primary()
 {
    let dir = unique_temp_dir("fix03-project-router-receipt");
    let project_dir = dir.join("project-workspace");
    flowy_core::fs::create_dir_all(&project_dir).unwrap();
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let home = handle.ensure_primary_router_session().unwrap();
    let project_router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-nonprimary".into(),
            root: project_dir,
        })
        .expect("create valid non-primary project Router");
    assert_ne!(home, project_router);
    let receipt = handle
        .accept_deferred_router_submission(
            &project_router,
            flowy_agent_core::PromptSubmission {
                text: "project router deferred receipt".into(),
                ..Default::default()
            },
        )
        .expect("accept deferred project Router receipt");
    drop(handle);

    let reopened = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let run = reopened
        .run_accepted_once()
        .expect("pump deferred project Router receipt")
        .expect("valid non-primary project Router receipt must be claimed");
    assert_eq!(run.receipt_id, receipt.id);
    assert_eq!(run.session_id, project_router);
    let queue = flowy_agent_core::AcceptanceQueue::new(dir.clone());
    let stored = queue.get(&receipt.id).unwrap().unwrap();
    assert!(
        !stored.cancelled,
        "existing Home primary must not cause a valid Project Router receipt to be cancelled"
    );
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !reopened.session_status(&project_router).is_busy()
                && reopened.session_lines(&project_router).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::User { text, .. }
                            if text == "project router deferred receipt"
                    )
                })
        },
        "non-primary Project Router receipt persisted onto its own Router",
    );
    assert_eq!(reopened.primary_router_id().as_deref(), Some(home.as_str()));
    drop(reopened);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_sole_unbound_router_deferred_receipt_drains_without_cancellation() {
    let dir = unique_temp_dir("fix03-sole-unbound-router-receipt");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let router = handle
        .create_router_session()
        .expect("create valid unbound Router");
    let receipt = handle
        .accept_deferred_router_submission(
            &router,
            flowy_agent_core::PromptSubmission {
                text: "sole unbound router deferred receipt".into(),
                ..Default::default()
            },
        )
        .expect("accept deferred unbound Router receipt");
    drop(handle);

    let reopened = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let run = reopened
        .run_accepted_once()
        .expect("pump sole unbound Router receipt")
        .expect("sole unbound Router receipt must be claimed");
    assert_eq!(run.receipt_id, receipt.id);
    assert_eq!(run.session_id, router);
    let queue = flowy_agent_core::AcceptanceQueue::new(dir.clone());
    let stored = queue.get(&receipt.id).unwrap().unwrap();
    assert!(
        !stored.cancelled,
        "unbound but durable valid Router receipt must not be cancelled"
    );
    crate::handle::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            !reopened.session_status(&router).is_busy()
                && reopened.session_lines(&router).iter().any(|line| {
                    matches!(
                        line,
                        ChatLine::User { text, .. }
                            if text == "sole unbound router deferred receipt"
                    )
                })
        },
        "sole unbound Router receipt persisted and executed",
    );
    drop(reopened);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix03_archive_probe_cache_and_corrupt_or_unsafe_fail_closed() {
    let root = unique_temp_dir("fix03-archive-probe");
    let rid = "fix03-archive-probe-router";
    let sessions = flowy_agent_core::SessionIndex::sessions_dir(&root);
    flowy_core::fs::create_dir_all(&sessions).unwrap();
    assert!(
        !super::space_state::router_archived_on_disk(&root, rid),
        "missing active and archive logs mean not archived"
    );
    let active = flowy_agent_core::SessionIndex::session_log_path(&root, rid);
    std::fs::write(
        &active,
        "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
    )
    .unwrap();
    assert!(!super::space_state::router_archived_on_disk(&root, rid));
    std::fs::write(
        &active,
        concat!(
            "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
            "{\"op\":\"append_message\",\"message\":{\"content\":[{\"text\":\"discuss snapshot and metadata_patch wording\"}]}}\n"
        ),
    )
    .unwrap();
    assert!(
        !super::space_state::router_archived_on_disk(&root, rid),
        "message/telemetry text containing snapshot or metadata_patch words is not an archive header"
    );
    std::fs::write(
        &active,
        concat!(
            "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
            "{\"op\":\"metadata_patch\",\"record\":{\"archived\":true}}\n"
        ),
    )
    .unwrap();
    assert!(
        super::space_state::router_archived_on_disk(&root, rid),
        "archived metadata patch must return true"
    );
    std::fs::write(
        &active,
        concat!(
            "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
            "{\"op\":\"metadata_patch\",\"record\":{\"archived\":true}}\n",
            "{\"op\":\"metadata_patch\",\"record\":{\"archived\":false}}\n"
        ),
    )
    .unwrap();
    assert!(
        !super::space_state::router_archived_on_disk(&root, rid),
        "unarchive metadata patch must invalidate the cache"
    );
    std::fs::write(
        &active,
        concat!(
            "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
            "{\"op\":\"metadata_patch\",\"record\":{\"archived\":tru\n"
        ),
    )
    .unwrap();
    assert!(
        super::space_state::router_archived_on_disk(&root, rid),
        "corrupted/truncated header record must fail closed"
    );
    std::fs::write(
        &active,
        "{\"op\":\"snapshot\",\"record\":{\"archived\":false}}\n",
    )
    .unwrap();
    assert!(
        !super::space_state::router_archived_on_disk(&root, rid),
        "valid unarchived log must recover from the cached corrupt snapshot"
    );
    flowy_core::fs::remove_file(&active).unwrap();
    let archived =
        flowy_agent_core::SessionIndex::archived_session_log_path(&root, rid);
    flowy_core::fs::create_dir_all(&archived).unwrap();
    assert!(
        super::space_state::router_archived_on_disk(&root, rid),
        "unsafe archived path (directory at log path) must fail closed as archived"
    );
    drop(sessions);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn card_resume_scope_recovery_rejects_hash_only_and_conflicting_cache() {
    let root = std::env::temp_dir().join(format!(
        "flowy-card-scope-recovery-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos())
    ));
    let project_a = root.join("project-a");
    let project_b = root.join("project-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let origin = "submission-card-origin";
    let scope_a = flowy_agent_core::TurnScope::project(
        Some("alpha".into()),
        project_a.clone(),
    );
    let scope_b =
        flowy_agent_core::TurnScope::project(Some("beta".into()), project_b);
    let mut record = SessionRecord {
        id: "r-card-scope-recovery".into(),
        role: SessionRole::Router,
        origin: SessionOrigin::Project {
            project_id: Some("alpha".into()),
        },
        workspace: Some(SessionWorkspace {
            root: project_a.clone(),
        }),
        ..SessionRecord::default()
    };
    let key_a = space_state::canonical_context_scope_key(
        &scope_a.origin,
        Some(project_a.as_path()),
    )
    .unwrap();
    record.turn_context_scopes.insert(origin.into(), key_a);
    assert_eq!(
        space_state::recover_card_resume_turn_scope(
            &root,
            &record,
            Some(origin),
        ),
        Err("project.folder_unavailable"),
        "hash-only context metadata must never be turned into a project scope"
    );
    record
        .submission_scopes
        .insert(origin.into(), scope_a.clone());
    let recovered = space_state::recover_card_resume_turn_scope(
        &root,
        &record,
        Some(origin),
    )
    .unwrap()
    .unwrap();
    assert_eq!(recovered.origin, scope_a.origin);
    assert_eq!(
        recovered.workspace.unwrap().root,
        crate::resolve_safe_local_dir(&project_a).unwrap()
    );
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            base_url: String::new(),
            model: String::new(),
            provider: String::new(),
            ..LlmConfig::default()
        },
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    space_state::record_turn_workspace_scope_with_engine(
        &root,
        &record.id,
        origin,
        space_state::TurnWorkspaceScope::from_turn_scope(&scope_b),
        &engine,
    );
    assert_eq!(
        space_state::recover_card_resume_turn_scope(
            &root,
            &record,
            Some(origin),
        ),
        Err("project.folder_unavailable"),
        "durable A and process-local B evidence conflict must fail closed"
    );
    drop(engine);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fix06_search_precise_fast_path_and_exclusions() {
    let dir = unique_temp_dir("fix06-fast-path");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let rev0 = handle.search_revision();
    let root_id = handle.create_router_session().unwrap();
    let rev1 = handle.search_revision();
    assert!(rev1 > rev0, "creating a session must bump search_revision");

    for idx in 0..56_usize {
        insert_test_worker(
            &handle,
            &root_id,
            &format!("w-noise-{idx:02}"),
            &format!("Routine Background Job {idx}"),
            TestWorkerSpec {
                origin: SessionOrigin::Home,
                workspace: None,
                status: TurnStatus::Completed,
                updated_at: 100 + idx as u64,
            },
        );
        push_assistant_line(
            &handle,
            &format!("w-noise-{idx:02}"),
            Some(&format!("m-noise-{idx:02}")),
            "ordinary background log entry",
        );
    }

    insert_test_worker(
        &handle,
        &root_id,
        "w-body-hit",
        "Quarterly Review",
        TestWorkerSpec {
            origin: SessionOrigin::Home,
            workspace: None,
            status: TurnStatus::Completed,
            updated_at: 500,
        },
    );
    push_assistant_line(
        &handle,
        "w-body-hit",
        Some("m-body-hit"),
        "NEEDLE_BODY verified variance table",
    );

    insert_test_worker(
        &handle,
        &root_id,
        "w-running-state",
        "Qinghe Finance",
        TestWorkerSpec {
            origin: SessionOrigin::Home,
            workspace: None,
            status: TurnStatus::Running,
            updated_at: 600,
        },
    );

    insert_test_worker(
        &handle,
        &root_id,
        "w-deleted-plan",
        "NEEDLE_BODY Deleted Candidate",
        TestWorkerSpec {
            origin: SessionOrigin::Home,
            workspace: None,
            status: TurnStatus::Completed,
            updated_at: 700,
        },
    );
    let store = handle
        .inner
        .state
        .artifact_store
        .get()
        .expect("artifact store");
    store
        .prepare_session_deletion("w-deleted-plan", &[], &[])
        .expect("prepare deletion plan");

    // 1. Body match must materialize only matched worker (not all 59) and
    //    check deletion plans in 1 directory read, excluding `w-deleted-plan`.
    handle.reset_search_stats();
    let body_hits = handle.search_precise("NEEDLE_BODY", 6, 6, &[]);
    let body_stats = handle.search_stats();
    assert_eq!(body_stats.deletion_plan_fs_checks, 1);
    assert_eq!(body_stats.workers_materialized, 1);
    assert_eq!(body_hits.works.len(), 1);
    assert_eq!(body_hits.works[0].work_id, "w-body-hit");
    assert!(
        body_hits
            .works
            .iter()
            .all(|w| w.work_id != "w-deleted-plan"),
        "active deletion plan must remain excluded: {:?}",
        body_hits.works
    );
    assert_eq!(body_hits.messages.len(), 1);
    assert_eq!(body_hits.messages[0].message_id, "m-body-hit");

    // 2. Multi-token localized state + title (`运行中 qinghe`) must still match
    //    without materializing unrelated noise workers.
    handle.reset_search_stats();
    let state_hits = handle.search_precise(
        "运行中 qinghe",
        6,
        6,
        &[(ChildWorkState::Running, "运行中")],
    );
    let state_stats = handle.search_stats();
    assert_eq!(state_stats.workers_materialized, 1);
    assert_eq!(state_hits.works.len(), 1);
    assert_eq!(state_hits.works[0].work_id, "w-running-state");

    // 3. `search_sessions_excluding_roots` with sole root covered must scan 0
    //    worker lines.
    handle.reset_search_stats();
    let mut covered = std::collections::HashSet::new();
    covered.insert(root_id.clone());
    let skipped =
        handle.search_sessions_excluding_roots("NEEDLE_BODY", 6, &covered);
    let skip_stats = handle.search_stats();
    assert_eq!(skipped.len(), 0);
    assert_eq!(skip_stats.lines_scanned, 0);

    // 4. Folding a Router section must bump search_revision.
    push_user_line(&handle, &root_id, Some("ru-1"), "fold me");
    let rev_before_fold = handle.search_revision();
    let _ = handle.request_fold_section(&root_id).unwrap();
    assert!(
        handle.search_revision() > rev_before_fold,
        "folding section must bump search_revision"
    );

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}

#[test]
fn fix06_search_revision_ignores_streaming_deltas_but_tracks_structural_changes()
 {
    let dir = unique_temp_dir("fix06-search-revision");
    let handle = AgentHandle::with_config(dir.clone(), LlmConfig::default());
    let root_id = handle.create_router_session().unwrap();
    let rev = handle.search_revision();
    for _ in 0..200 {
        handle.inner.state.stream_changed(&root_id);
    }
    assert_eq!(
        handle.search_revision(),
        rev,
        "high-frequency streaming deltas must not bump search_revision"
    );

    handle
        .rename_session(&root_id, "结构刷新标题 STRUCTURAL_TITLE")
        .unwrap();
    let rev_rename = handle.search_revision();
    assert!(
        rev_rename > rev,
        "renaming a session must bump search_revision"
    );
    for _ in 0..50 {
        handle.inner.state.stream_changed(&root_id);
    }
    assert_eq!(
        handle.search_revision(),
        rev_rename,
        "streaming after a structural change must not bump search_revision again"
    );

    {
        use flowy_agent_core::TurnObserver as _;
        let observer = crate::handle::observer::UiObserver {
            state: Arc::clone(&handle.inner.state),
        };
        observer.assistant_text(&root_id, "新提交的助手消息 STREAM_REV_NEEDLE");
    }
    let rev_text = handle.search_revision();
    assert!(
        rev_text > rev_rename,
        "committed assistant text append must bump search_revision"
    );
    let hits = handle.search_precise("STREAM_REV_NEEDLE", 0, 4, &[]);
    assert!(
        hits.messages.iter().any(|hit| {
            hit.session_id == root_id
                && hit.snippet.contains("STREAM_REV_NEEDLE")
        }),
        "newly appended assistant text must be searchable: {:?}",
        hits.messages
    );
    for _ in 0..50 {
        handle.inner.state.stream_changed(&root_id);
    }
    assert_eq!(
        handle.search_revision(),
        rev_text,
        "streaming after committed text must not bump search_revision"
    );

    drop(handle);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}
