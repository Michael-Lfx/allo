use super::*;
use std::time::{Duration, Instant};

#[test]
fn session_workspace_folder_without_project_id_persists_through_cold_index_rebuild()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-ws-cold-rebuild-{}", next_stamp()));
    let folder = root.join("my-repo-alpha");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(&folder).unwrap();
    let clean_folder = crate::strip_verbatim_prefix(&folder);

    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let expected_gen = handle.context_generation();
    let sid = handle
        .submit_router_chat_if_active(
            0xA101,
            "Inspect the repo",
            None,
            expected_gen,
            Some(AgentWorkspace::for_root(folder.clone())),
        )
        .expect("submit bound-folder router chat");

    let deadline = Instant::now()
        + super::router_tests::common::effective_wait_timeout(
            Duration::from_secs(10),
        );
    while handle.session_status(&sid).is_busy() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(handle.active_bound_workspace(), Some(clean_folder.clone()));
    assert_eq!(
        handle.session_bound_workspace(&sid),
        Some(clean_folder.clone())
    );
    assert_eq!(
        lock(&handle.inner.state.workspace_for_new_sessions)
            .as_ref()
            .map(|ws| ws.root.clone()),
        Some(clean_folder.clone()),
        "workspace_for_new_sessions must store the canonicalized clean path"
    );

    let home_id = handle
        .create_router_session()
        .expect("create home router session");
    assert_eq!(handle.session_bound_workspace(&home_id), None);

    let summaries = handle.list_sessions();
    let bound_summary = summaries
        .iter()
        .find(|item| item.id == sid)
        .expect("bound session listed");
    assert_eq!(bound_summary.project_id, None);
    assert_eq!(bound_summary.workspace_root, Some(clean_folder.clone()));
    let home_summary = summaries
        .iter()
        .find(|item| item.id == home_id)
        .expect("home session listed");
    assert_eq!(home_summary.workspace_root, None);
    drop(handle);

    // Force cold rebuild from history.json by deleting index.json.
    let index_path = crate::index::SessionIndex::path(&root);
    assert!(
        flowy_core::fs::is_file(&index_path),
        "index.json must exist before removal"
    );
    std::fs::remove_file(&index_path).unwrap();

    let reopened = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rebuilt_summaries = reopened.list_sessions();
    let rebuilt_bound = rebuilt_summaries
        .iter()
        .find(|item| item.id == sid)
        .expect("rebuilt bound session listed");
    assert_eq!(rebuilt_bound.project_id, None);
    assert_eq!(
        rebuilt_bound.workspace_root,
        Some(clean_folder.clone()),
        "cold index rebuild must restore external workspace_root even when project_id is None"
    );
    reopened
        .select_session(&sid)
        .expect("select rebuilt session");
    assert_eq!(reopened.active_bound_workspace(), Some(clean_folder));
    assert_eq!(reopened.session_bound_workspace(&home_id), None);

    // Deleting the session must never delete the user's local directory.
    reopened.delete_session(&sid).expect("delete bound session");
    assert!(
        flowy_core::fs::is_dir(&folder),
        "deleting a session bound to a local folder must keep the user folder intact"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_workspace_deferred_draft_without_project_id_preserves_turn_scope_after_restart()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-ws-deferred-{}", next_stamp()));
    let folder = root.join("deferred-folder-beta");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(&folder).unwrap();
    let clean_folder = crate::strip_verbatim_prefix(&folder);

    let offline = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let receipt = offline
        .accept_deferred_draft(
            "Run deferred task in folder",
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(folder)),
            SessionRole::Router,
        )
        .expect("accept deferred folder draft");
    drop(offline);

    let online = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let run = online
        .run_accepted_once()
        .expect("drain deferred draft")
        .expect("expected accepted run");
    assert_eq!(run.receipt_id, receipt.id);
    let deadline = Instant::now()
        + super::router_tests::common::effective_wait_timeout(
            Duration::from_secs(10),
        );
    while online.session_status(&run.session_id).is_busy()
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }

    let summary = online
        .list_sessions()
        .into_iter()
        .find(|item| item.id == run.session_id)
        .expect("created deferred session listed");
    // FIX-03 contract: a deferred cold-start Router draft converges on the
    // single Home-scoped primary Router; its originally selected folder is
    // preserved durably as the turn's scope instead of becoming the Router's
    // session-level workspace.
    assert_eq!(summary.project_id, None);
    assert_eq!(
        summary.workspace_root, None,
        "single primary Router must remain Home-scoped (workspace_root = None)"
    );
    assert_eq!(online.session_bound_workspace(&run.session_id), None);
    assert_eq!(
        online.primary_router_id().as_deref(),
        Some(run.session_id.as_str())
    );
    let replay_sub_key = format!("submission-{:032x}", run.submission);
    let persisted_scope = {
        let engine = lock(&online.inner.engine).clone().expect("engine ready");
        engine
            .with_session(&run.session_id, |rec| {
                rec.submission_scopes.get(&replay_sub_key).cloned()
            })
            .flatten()
            .expect("deferred Project folder turn scope must be persisted")
    };
    assert_eq!(
        persisted_scope
            .workspace
            .as_ref()
            .map(|ws| ws.root.as_path()),
        Some(clean_folder.as_path()),
        "original bound folder must survive restart as the durable turn scope"
    );

    drop(online);
    let reopened = AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(reopened.session_bound_workspace(&run.session_id), None);
    let reopened_scope = {
        let engine =
            lock(&reopened.inner.engine).clone().expect("engine ready");
        engine.with_session(&run.session_id, |rec| {
            rec.submission_scopes.get(&replay_sub_key).cloned()
        })
    };
    assert_eq!(
        reopened_scope
            .flatten()
            .and_then(|scope| scope.workspace.map(|ws| ws.root)),
        Some(clean_folder),
        "durable turn scope must survive a fresh handle reopen"
    );

    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_workspace_search_matches_folder_name_without_leaking_home_sandbox() {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-ws-search-{}", next_stamp()));
    let folder = root.join("apollo-billing-service");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(&folder).unwrap();
    let clean_folder = crate::strip_verbatim_prefix(&folder);

    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let bound_id = handle
        .create_router_project_session(AgentWorkspace::for_root(folder))
        .expect("create folder-bound router session");
    handle
        .rename_session(&bound_id, "Daily check")
        .expect("rename bound session");

    let home_id = handle
        .create_router_session()
        .expect("create home router session");
    handle
        .rename_session(&home_id, "Weather question")
        .expect("rename home session");

    let hits = handle.search_sessions("apollo-billing", 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].session_id, bound_id);
    assert_eq!(hits[0].project_id, None);
    assert_eq!(hits[0].workspace_root, Some(clean_folder));

    let sandbox_hits = handle.search_sessions("workspaces", 10);
    assert!(
        sandbox_hits.iter().all(|hit| hit.session_id != home_id),
        "internal managed sandbox path must never match Home sessions: {sandbox_hits:?}"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_workspace_override_deliver_artifact_succeeds_for_bound_folder_without_project_id()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-ws-override-{}", next_stamp()));
    let folder = root.join("deck-workspace");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(&folder).unwrap();
    let deck = folder.join("briefing.pptx");
    std::fs::write(&deck, b"PK\x03\x04bound-workspace-deck").unwrap();

    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let sid = handle
        .create_router_project_session(AgentWorkspace::for_root(folder))
        .expect("create folder-bound session");

    let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let report = gate
        .record_report(
            &deck,
            vec![crate::delivery::Issue {
                code: "STRUCTURE".into(),
                field: "slides".into(),
            }],
            100,
        )
        .expect("record failed verification report");

    let artifact_id = handle
        .override_deliver_artifact(
            &sid,
            &report.id,
            &deck.display().to_string(),
        )
        .expect("bound-folder session should allow explicit override delivery");
    let store = handle.artifact_store().expect("artifact store");
    let record = store
        .get(&artifact_id)
        .expect("read artifact record")
        .expect("artifact present");
    assert_eq!(
        record.manifest.origin,
        SessionOrigin::Project { project_id: None }
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_workspace_search_matches_windows_backslash_query() {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-ws-backslash-{}", next_stamp()));
    let folder = root.join("repos").join("acme-ledger");
    std::fs::create_dir_all(&folder).unwrap();
    let folder = std::fs::canonicalize(&folder).unwrap();
    let clean_folder = crate::strip_verbatim_prefix(&folder);

    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let bound_id = handle
        .create_router_project_session(AgentWorkspace::for_root(folder))
        .expect("create folder-bound router session");
    handle
        .rename_session(&bound_id, "Quarterly review")
        .expect("rename bound session");

    for query in [r"repos\acme-ledger", "repos/acme-ledger", "acme-ledger"] {
        let hits = handle.search_sessions(query, 10);
        assert_eq!(hits.len(), 1, "expected 1 hit for query `{query}`");
        assert_eq!(hits[0].session_id, bound_id);
        assert_eq!(hits[0].workspace_root, Some(clean_folder.clone()));
    }

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_turn_usage_index_aggregates_router_and_worker_and_preserves_legacy_state()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-turn-usage-idx-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            provider: "flowy".into(),
            base_url: "https://server.flowyaipc.com/claw/v1".into(),
            ..LlmConfig::default()
        },
    );
    assert_eq!(handle.current_config().provider, "flowy");

    let router_id = handle.create_router_session().expect("router session");
    let empty = handle.session_turn_usage_index(&router_id);
    assert_eq!(empty.tracking, flowy_agent_core::SessionTurnTracking::Empty);

    {
        let engine = lock(&handle.inner.engine).clone().expect("engine ready");
        engine
            .create_session_with_role(
                "w-child-1".into(),
                20,
                SessionOrigin::Home,
                None,
                SessionRole::Worker,
                Some(router_id.clone()),
                WorkAccessMode::ReadWrite,
            )
            .expect("create worker");
        engine
            .append_message(
                &router_id,
                Message {
                    id: "u-legacy-router".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("legacy prompt")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append router msg");
        engine
            .append_message(
                "w-child-1",
                Message {
                    id: "u-worker-tracked".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("worker brief")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some("turn-worker-001".into()),
                    submission: None,
                },
            )
            .expect("append worker msg");
    }

    let aggregated = handle.session_turn_usage_index(&router_id);
    assert_eq!(
        aggregated.tracking,
        flowy_agent_core::SessionTurnTracking::Partial
    );
    assert_eq!(aggregated.total_turns, 2);
    assert_eq!(aggregated.untracked_turn_count, 1);
    assert_eq!(aggregated.tracked_turn_ids, vec!["turn-worker-001"]);

    let worker_only = handle.session_turn_usage_index("w-child-1");
    assert_eq!(
        worker_only.tracking,
        flowy_agent_core::SessionTurnTracking::Ready
    );
    assert_eq!(worker_only.latest_turn_id(), Some("turn-worker-001"));

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_turn_usage_index_latest_turn_id_tracks_router_followup_after_worker()
{
    let root = std::env::temp_dir()
        .join(format!("flowy-turn-usage-order-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            provider: "flowy".into(),
            base_url: "https://server.flowyaipc.com/claw/v1".into(),
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().expect("router session");
    let turn_1 = "01960000-0001-7000-8000-000000000001".to_owned();
    let worker_turn = "01960000-0002-7000-8000-000000000002".to_owned();
    let turn_2 = "01960000-0003-7000-8000-000000000003".to_owned();

    {
        let engine = lock(&handle.inner.engine).clone().expect("engine ready");
        engine
            .create_session_with_role(
                "w-child-order".into(),
                20,
                SessionOrigin::Home,
                None,
                SessionRole::Worker,
                Some(router_id.clone()),
                WorkAccessMode::ReadWrite,
            )
            .expect("create worker");
        engine
            .append_message(
                &router_id,
                Message {
                    id: "u-router-1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("turn 1")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(turn_1.clone()),
                    submission: None,
                },
            )
            .expect("append router turn 1");
        engine
            .append_message(
                "w-child-order",
                Message {
                    id: "u-worker-1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("worker brief")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(worker_turn.clone()),
                    submission: None,
                },
            )
            .expect("append worker turn");
        engine
            .append_message(
                &router_id,
                Message {
                    id: "u-router-2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("turn 2 direct")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: Some(turn_2.clone()),
                    submission: None,
                },
            )
            .expect("append router turn 2");
    }

    let aggregated = handle.session_turn_usage_index(&router_id);
    assert_eq!(
        aggregated.tracking,
        flowy_agent_core::SessionTurnTracking::Ready
    );
    assert_eq!(
        aggregated.tracked_turn_ids,
        vec![turn_1, worker_turn, turn_2.clone()]
    );
    assert_eq!(aggregated.latest_turn_id(), Some(turn_2.as_str()));

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_invocation_records_pairs_raw_args_ok_error_and_running_calls() {
    let root = std::env::temp_dir()
        .join(format!("flowy-session-invocations-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let sid = handle.create_session().expect("create session");

    {
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        engine
            .append_message(
                &sid,
                Message {
                    id: "u-1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("Turn 1 read")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append u1");
        engine
            .append_message(
                &sid,
                Message {
                    id: "a-1".into(),
                    role: Role::Assistant,
                    content: vec![ContentBlock::ToolCall {
                        id: "call-ok".into(),
                        name: "read_file".into(),
                        arguments: r#"{"path":"pricing.md","limit":50}"#.into(),
                    }],
                    source: MessageSource::Model {
                        provider: "test".into(),
                        model: "test".into(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append a1");
        engine
            .append_message(
                &sid,
                Message {
                    id: "tr-1".into(),
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_call_id: "call-ok".into(),
                        content: vec![ContentBlock::text("# Pricing\nRow 1")],
                        is_error: Some(false),
                        artifact: None,
                    }],
                    source: MessageSource::Tool {
                        tool: "read_file".into(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append tr1");
        engine
            .append_message(
                &sid,
                Message {
                    id: "u-2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::text("Turn 2 fetch")],
                    source: MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append u2");
        engine
            .append_message(
                &sid,
                Message {
                    id: "a-2".into(),
                    role: Role::Assistant,
                    content: vec![
                        ContentBlock::ToolCall {
                            id: "call-err".into(),
                            name: "shell_exec".into(),
                            arguments:
                                r#"{"cmd":"curl https://api.example.com"}"#
                                    .into(),
                        },
                        ContentBlock::ToolCall {
                            id: "call-running".into(),
                            name: "web_fetch".into(),
                            arguments: r#"{"url":"https://docs.example.com"}"#
                                .into(),
                        },
                    ],
                    source: MessageSource::Model {
                        provider: "test".into(),
                        model: "test".into(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append a2");
        engine
            .append_message(
                &sid,
                Message {
                    id: "tr-2".into(),
                    role: Role::User,
                    content: vec![ContentBlock::ToolResult {
                        tool_call_id: "call-err".into(),
                        content: vec![ContentBlock::text(
                            "timeout after 30s (exit 124)",
                        )],
                        is_error: Some(true),
                        artifact: None,
                    }],
                    source: MessageSource::Tool {
                        tool: "shell_exec".into(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .expect("append tr2");
    }

    let records = handle.session_invocation_records(&sid);
    assert_eq!(records.len(), 3);

    assert_eq!(records[0].turn_index, 0);
    assert_eq!(records[0].tool_call_id, "call-ok");
    assert_eq!(records[0].tool_name, "read_file");
    assert_eq!(
        records[0].arguments_json,
        r#"{"path":"pricing.md","limit":50}"#
    );
    assert_eq!(records[0].output.as_deref(), Some("# Pricing\nRow 1"));
    assert!(!records[0].is_error);

    assert_eq!(records[1].turn_index, 1);
    assert_eq!(records[1].tool_call_id, "call-err");
    assert_eq!(records[1].tool_name, "shell_exec");
    assert_eq!(
        records[1].arguments_json,
        r#"{"cmd":"curl https://api.example.com"}"#
    );
    assert_eq!(
        records[1].output.as_deref(),
        Some("timeout after 30s (exit 124)")
    );
    assert!(records[1].is_error);

    assert_eq!(records[2].turn_index, 1);
    assert_eq!(records[2].tool_call_id, "call-running");
    assert_eq!(records[2].tool_name, "web_fetch");
    assert!(records[2].output.is_none());
    assert!(!records[2].is_error);

    assert!(
        handle
            .session_invocation_records("nonexistent-session-id")
            .is_empty(),
        "missing session must return empty invocation list"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_telemetry_merges_live_tail_clears_on_settle_and_isolates_router_from_worker()
 {
    use flowy_agent_core::{
        InvocationTelemetryKind, InvocationTelemetryRecord,
        InvocationTelemetryStatus, SessionRecord, SessionRole, WorkAccessMode,
    };

    let root = std::env::temp_dir()
        .join(format!("flowy-session-telemetry-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let router_id = handle.create_session().expect("router session");
    let worker_id = "worker-isolated-1".to_owned();

    let make_llm_record = |turn_index: usize,
                           input_tokens: Option<u64>,
                           output_tokens: Option<u64>,
                           cache_read_tokens: Option<u64>,
                           request_id: &str| {
        InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::LlmCall,
            status: InvocationTelemetryStatus::Ok,
            turn_index,
            turn_id: Some(format!("turn-{turn_index}")),
            tool_call_id: None,
            tool_name: None,
            started_at_ms: 1_000 + u64::try_from(turn_index).unwrap_or(0),
            duration_ms: Some(120),
            ttft_ms: Some(45),
            model_id: Some("deepseek-v4".to_owned()),
            provider: Some("flowy".to_owned()),
            request_id: Some(request_id.to_owned()),
            http_status: Some(200),
            error_code: None,
            stop_reason: Some("stop".to_owned()),
            input_tokens,
            output_tokens,
            cache_read_tokens,
            cache_write_tokens: None,
            is_sidecar: false,
        }
    };

    // Seed persisted Engine telemetry separately for Router and Child Worker.
    let durable_router_rec =
        make_llm_record(0, Some(12_000), Some(300), Some(8_000), "req-r0");
    let durable_worker_rec =
        make_llm_record(0, Some(4_500), Some(150), Some(1_000), "req-w0");
    {
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        let mut router_rec = engine
            .with_session(&router_id, Clone::clone)
            .expect("router record exists");
        router_rec.role = SessionRole::Router;
        router_rec.append_telemetry(vec![durable_router_rec.clone()]);
        engine
            .insert_session(router_rec)
            .expect("persist router telemetry");

        let mut worker_rec = SessionRecord {
            id: worker_id.clone(),
            role: SessionRole::Worker,
            root_session_id: Some(router_id.clone()),
            access_mode: WorkAccessMode::ReadOnly,
            ..SessionRecord::default()
        };
        worker_rec.append_telemetry(vec![durable_worker_rec]);
        engine
            .insert_session(worker_rec)
            .expect("persist worker telemetry");
    }

    // Router and Worker report completely independent context usage.
    assert_eq!(
        handle.latest_reported_context_usage(&router_id),
        Some(ReportedContextUsage {
            total_input_tokens: 12_000,
            output_tokens: 300,
            cache_read_tokens: Some(8_000),
            cache_write_tokens: None,
        })
    );
    assert_eq!(
        handle.latest_reported_context_usage(&worker_id),
        Some(ReportedContextUsage {
            total_input_tokens: 4_500,
            output_tokens: 150,
            cache_read_tokens: Some(1_000),
            cache_write_tokens: None,
        })
    );

    // Push a live in-flight record via UiObserver::telemetry -> visible immediately.
    let observer = super::observer::UiObserver {
        state: Arc::clone(&handle.inner.state),
    };
    let live_router_rec =
        make_llm_record(1, Some(18_400), Some(420), Some(11_000), "req-r1");
    observer.telemetry(&router_id, &live_router_rec);
    let merged = handle.session_telemetry_records(&router_id);
    assert_eq!(merged.len(), 2);
    assert_eq!(merged[0], durable_router_rec);
    assert_eq!(merged[1], live_router_rec);
    assert_eq!(
        handle.latest_reported_context_usage(&router_id),
        Some(ReportedContextUsage {
            total_input_tokens: 18_400,
            output_tokens: 420,
            cache_read_tokens: Some(11_000),
            cache_write_tokens: None,
        })
    );
    // Worker remains completely untouched by Router live telemetry.
    assert_eq!(
        handle
            .latest_reported_context_usage(&worker_id)
            .map(|usage| usage.total_input_tokens),
        Some(4_500)
    );

    // Simulate Engine saving durable record BEFORE observer settles ->
    // overlap is momentarily visible, then settling clears live tail AND
    // bumps `telemetry_revision` so Worker/Router UI stamps reconcile.
    let rev_after_push = handle.telemetry_revision();
    assert!(rev_after_push > 0);
    {
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        let mut router_rec = engine
            .with_session(&router_id, Clone::clone)
            .expect("router record exists");
        router_rec.append_telemetry(vec![live_router_rec.clone()]);
        engine
            .insert_session(router_rec)
            .expect("persist settled turn");
    }
    let pre_settle_overlap = handle.session_telemetry_records(&router_id);
    assert_eq!(
        pre_settle_overlap.len(),
        3,
        "before observer settles, durable + live tail overlap must be observable"
    );
    observer.finished(&router_id, LoopOutcome::Completed);
    let rev_after_settle = handle.telemetry_revision();
    assert!(
        rev_after_settle > rev_after_push,
        "clearing a non-empty live telemetry tail on settle must bump telemetry_revision"
    );
    let settled = handle.session_telemetry_records(&router_id);
    assert_eq!(settled.len(), 2, "must not duplicate settled live records");
    assert_eq!(settled[0], durable_router_rec);
    assert_eq!(settled[1], live_router_rec);

    // Settling again when no live tail exists must NOT spuriously bump revision.
    observer.finished(&router_id, LoopOutcome::Completed);
    assert_eq!(handle.telemetry_revision(), rev_after_settle);

    // Worker `saving_files` settlement also clears live tail and bumps revision.
    let live_worker_rec =
        make_llm_record(1, Some(9_200), Some(210), Some(3_000), "req-w1");
    observer.telemetry(&worker_id, &live_worker_rec);
    let rev_before_worker_saving = handle.telemetry_revision();
    {
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        let mut worker_rec = engine
            .with_session(&worker_id, Clone::clone)
            .expect("worker record exists");
        worker_rec.append_telemetry(vec![live_worker_rec]);
        engine
            .insert_session(worker_rec)
            .expect("persist worker settled turn");
    }
    assert_eq!(handle.session_telemetry_records(&worker_id).len(), 3);
    observer.saving_files(&worker_id);
    assert!(
        handle.telemetry_revision() > rev_before_worker_saving,
        "worker saving_files must bump telemetry_revision when clearing live tail"
    );
    assert_eq!(handle.session_telemetry_records(&worker_id).len(), 2);
    assert_eq!(
        handle
            .latest_reported_context_usage(&worker_id)
            .map(|usage| usage.total_input_tokens),
        Some(9_200)
    );

    // Sidecar LLM calls (auto-title / L3 semantic verify) carry their own
    // small isolated `input_tokens`, so they must remain visible in telemetry
    // and Flowy billing call counts WITHOUT overwriting the session's reported
    // Context Window usage meter.
    let mut sidecar_title_rec =
        make_llm_record(0, Some(60), Some(12), None, "req-sidecar-title");
    sidecar_title_rec.is_sidecar = true;
    {
        let engine = lock(&handle.inner.engine)
            .clone()
            .expect("engine initialized");
        engine
            .append_session_telemetry(&worker_id, vec![sidecar_title_rec])
            .expect("append sidecar telemetry");
    }
    assert_eq!(
        handle
            .latest_reported_context_usage(&worker_id)
            .map(|usage| usage.total_input_tokens),
        Some(9_200),
        "sidecar LLM call must never collapse the session context window meter"
    );
    let worker_telemetry = handle.session_telemetry_records(&worker_id);
    assert_eq!(worker_telemetry.len(), 3);
    assert_eq!(
        flowy_agent_core::count_flowy_llm_calls_by_turn(&worker_telemetry)
            .get("turn-0"),
        Some(&2),
        "sidecar LLM call must still count toward Flowy per-turn observed_llm_calls"
    );

    // Zero-token LLM calls and missing sessions must never fabricate reported usage.
    let zero_sid = handle.create_session().expect("zero session");
    observer.telemetry(
        &zero_sid,
        &make_llm_record(0, None, None, None, "req-zero"),
    );
    assert_eq!(handle.latest_reported_context_usage(&zero_sid), None);
    assert_eq!(
        handle.session_telemetry_records("nonexistent-session-id"),
        Vec::<InvocationTelemetryRecord>::new()
    );
    assert_eq!(
        handle.latest_reported_context_usage("nonexistent-session-id"),
        None
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}
