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

    // Unsafe directory occupying router_space.lock fails closed without removing it.
    let lock_dir = dir.join("router_space.lock");
    flowy_core::fs::create_dir(&lock_dir).unwrap();
    let locked_err = space_state::with_space_lock(&dir, || ());
    assert!(locked_err.is_err());
    assert!(flowy_core::fs::is_dir(&lock_dir));
    let _ = flowy_core::fs::remove_dir_all(&dir);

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
    assert_eq!(
        live.get(&res_a.work_id)
            .and_then(LiveSessionState::bound_workspace_root),
        Some(proj_a)
    );
    assert_eq!(
        live.get(&res_b.work_id)
            .and_then(LiveSessionState::bound_workspace_root),
        Some(proj_b)
    );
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

    // `LockFileGuard` refuses to unlink when another owner replaced the token.
    let lock_path = dir.join("router_space.lock");
    space_state::with_space_lock(&dir, || {
        flowy_core::fs::write(&lock_path, b"pid=999999;nonce=other\n").unwrap();
    })
    .unwrap();
    assert_eq!(
        flowy_core::fs::read(&lock_path).unwrap(),
        b"pid=999999;nonce=other\n"
    );
    flowy_core::fs::remove_file(&lock_path).unwrap();
    space_state::with_space_lock(&dir, || ()).unwrap();
    assert!(!flowy_core::fs::exists(&lock_path).unwrap());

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
