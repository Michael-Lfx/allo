use super::*;
use std::time::{Duration, Instant};

#[test]
fn accepting_with_no_live_session_creates_none_and_leaves_no_hint() {
    let root = std::env::temp_dir()
        .join(format!("flowy-accept-nosession-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    assert_eq!(handle.active_session_id(), None);

    let receipt = handle.accept_deferred("orphan prompt").expect("accepted");

    // The receipt must not claim a session it never had. Before this fix
    // `accept_deferred` called `ensure_active_session()`, which creates one,
    // so the receipt was pinned to an empty conversation the user never had.
    assert!(
        receipt.session_hint.is_none(),
        "no session was live, so there is nothing to hint at"
    );
    assert_eq!(
        handle.active_session_id(),
        None,
        "accepting must not switch the active session"
    );
    assert!(
        handle.list_sessions().is_empty(),
        "accepting must not create a session"
    );

    // Still durable, still readable.
    let pending = handle.pending_acceptances();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].text, "orphan prompt");

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn accepting_while_a_session_is_live_keeps_it_only_as_a_hint() {
    let root = std::env::temp_dir()
        .join(format!("flowy-accept-hint-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let id = handle.create_session().expect("session");

    let receipt = handle.accept_deferred("hinted prompt").expect("accepted");
    assert_eq!(receipt.session_hint.as_deref(), Some(id.as_str()));
    // The hint did not change which session is active.
    assert_eq!(handle.active_session_id().as_deref(), Some(id.as_str()));

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn a_receipt_for_a_busy_session_waits_instead_of_forking() {
    let root = std::env::temp_dir()
        .join(format!("flowy-accept-busy-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let hinted = handle.create_session().expect("hinted session");
    let receipt = handle
        .accept_deferred("wait for the hinted session")
        .expect("accepted");
    assert_eq!(receipt.session_hint.as_deref(), Some(hinted.as_str()));

    // The user moved on to another session; the hinted one is still busy.
    handle.create_session().expect("other session");
    lock(&handle.inner.state.live)
        .get_mut(&hinted)
        .expect("hinted session is live")
        .status = TurnStatus::Running;

    assert!(
        handle.run_accepted_once().expect("pump").is_none(),
        "the busy session's receipt must wait"
    );
    assert_eq!(
        handle.list_sessions().len(),
        2,
        "waiting must not fork a new conversation"
    );
    assert!(!handle.has_active_claim(), "nothing was claimed");
    let pending = handle.pending_acceptances();
    assert_eq!(pending.len(), 1);
    assert!(
        pending[0].taken_at_ms.is_none(),
        "waiting must not inflate the attempt count"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn studio_restart_never_claims_ordinary_pending_input_or_creates_a_router() {
    let root = std::env::temp_dir()
        .join(format!("flowy-studio-restart-{}", next_stamp()));
    let config = LlmConfig {
        api_key: None,
        ..LlmConfig::default()
    };
    let before = AgentHandle::with_config(root.clone(), config.clone());
    let id = before.accept_deferred("ordinary old draft").unwrap().id;
    drop(before);
    let studio = AgentHandle::for_studio(root.clone(), config, false);
    studio.set_creation_enabled(true);
    assert!(studio.run_accepted_once().unwrap().is_none());
    let pending = studio.receipt_by_id(&id).unwrap();
    assert_eq!(pending.attempts, 0);
    assert_eq!(pending.text, "ordinary old draft");
    assert!(!pending.cancelled);
    assert!(studio.list_sessions().is_empty());
    drop(studio);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn run_accepted_once_submits_the_receipt_prompt() {
    let root = std::env::temp_dir()
        .join(format!("flowy-exec-prompt-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    handle.create_session().expect("session");
    handle.accept_deferred("from the input").expect("accepted");

    let run = handle.run_accepted_once().expect("pump").expect("claimed");
    assert_ne!(run.receipt_id, "");
    assert!(
        handle.chat_history().rows.iter().any(|row| matches!(
            row,
            crate::projection::ChatLine::User { text, .. }
                if text == "from the input"
        )),
        "the submitted prompt must match the accepted receipt"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn native_office_writers_are_absent() {
    let root = std::path::Path::new(".");
    for registry in [
        tool_registry(root, root, &[], Vec::new()),
        read_only_tool_registry(root, &[], Vec::new()),
    ] {
        for name in ["create_deck", "create_docx", "create_xlsx", "edit_xlsx"] {
            assert!(registry.get(name).is_none());
        }
    }
}

#[test]
fn accept_deferred_hands_back_a_receipt_a_fresh_handle_still_finds() {
    let root =
        std::env::temp_dir().join(format!("flowy-accept-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);

    let receipt = handle
        .accept_deferred("second prompt while the first turn runs")
        .expect("accepted while busy");
    assert_eq!(receipt.text, "second prompt while the first turn runs");
    assert!(receipt.taken_at_ms.is_none());

    // A separate handle over the same root is the "restart the client"
    // shape: no in-memory state is shared, only the receipt file.
    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let pending = reopened.pending_acceptances();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, receipt.id);
    assert_eq!(pending[0].text, receipt.text);

    drop(handle);
    drop(reopened);
    std::fs::remove_dir_all(&root).ok();
}

#[test]
fn empty_selection_revision_prevents_sending_home_draft_into_a_new_project() {
    let root =
        std::env::temp_dir().join(format!("flowy-context-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let captured = handle.context_generation();
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    handle.set_workspace_for_new_sessions(Some(AgentWorkspace {
        project_id: "project-1".into(),
        root: project,
    }));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("project-1".into()),
    });
    assert_eq!(handle.active_session_id(), None);
    assert_eq!(
        handle.submit_chat_if_active(1, "Home draft", None, captured),
        Err("notice.agent_busy")
    );
    assert!(handle.list_sessions().is_empty());
    assert_eq!(handle.lines().as_slice(), []);
    drop(handle);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn review_attention_retry_delivery_recovers_only_the_selected_submission() {
    use crate::artifact_store::PrepareArtifact;

    let root = std::env::temp_dir()
        .join(format!("flowy-retry-delivery-{}", next_stamp()));
    let config = LlmConfig::default();
    let handle = AgentHandle::uninitialized(root.clone(), config.clone());
    let state = Arc::clone(&handle.inner.state);
    let observer: Arc<dyn TurnObserver> = Arc::new(UiObserver {
        state: Arc::clone(&state),
    });
    let engine = Arc::new(
        Engine::open(root.clone(), engine_config(&config, &root), observer)
            .unwrap(),
    );
    engine
        .create_session_with_metadata(
            "home".into(),
            1,
            SessionOrigin::Home,
            Some(SessionWorkspace {
                root: root.join("workspace"),
            }),
        )
        .unwrap();
    let output = root.join("outputs").join("submission-1");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(output.join("report.md"), b"# report\n").unwrap();
    let store = ArtifactStore::open(root.join("artifacts")).unwrap();
    let receipt = store
        .prepare(PrepareArtifact {
            source_root: output,
            relative_path: "report.md".into(),
            source_relative_path: "report.md".into(),
            conversation_import: false,
            session_id: "home".into(),
            submission_id: "submission-1".into(),
            tool_call_id: "call-1".into(),
            delivery_key: "report".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let other_output = root.join("outputs").join("submission-2");
    std::fs::create_dir_all(&other_output).unwrap();
    std::fs::write(other_output.join("other.md"), b"# other\n").unwrap();
    let other = store
        .prepare(PrepareArtifact {
            source_root: other_output,
            relative_path: "other.md".into(),
            source_relative_path: "other.md".into(),
            conversation_import: false,
            session_id: "home".into(),
            submission_id: "submission-2".into(),
            tool_call_id: "call-2".into(),
            delivery_key: "other".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let mut record = engine.session("home").unwrap();
    record.delivery_commits.push(DeliveryCommit {
        session_id: "home".into(),
        submission_id: "submission-1".into(),
        artifact_ids: vec![receipt.artifact_id.clone()],
        completed_successfully: true,
        committed_at_ms: 1,
        origin: SessionOrigin::Home,
        origin_title_snapshot: "Home".into(),
        dependency: None,
    });
    record.delivery_commits.push(DeliveryCommit {
        submission_id: "submission-2".into(),
        artifact_ids: vec![other.artifact_id],
        ..record.delivery_commits[0].clone()
    });
    engine.insert_session(record).unwrap();
    *lock(&handle.inner.engine) = Some(engine);
    let _ = state.artifact_store.set(store.clone());
    *lock(&state.active) = Some("home".into());
    lock(&state.live).insert(
        "home".into(),
        LiveSessionState {
            projection: ChatProjection::from_lines(vec![ChatLine::Status {
                text: "chat.status_delivery_failed".into(),
            }]),
            title: "Home".into(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status: TurnStatus::DeliveryFailed,
            updated_at: 1,
            turn_started_at: None,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            heartbeat: None,
            role: SessionRole::Standard,
            root_session_id: None,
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

    if let Some(live) = lock(&state.live).get_mut("home") {
        live.status = TurnStatus::Running;
    }
    assert_eq!(
        handle.retry_delivery(Some("home")),
        Err("notice.agent_busy")
    );
    if let Some(live) = lock(&state.live).get_mut("home") {
        live.status = TurnStatus::DeliveryFailed;
    }
    let retry = |submission_id: &str| {
        handle.apply_card_action(CardAction::RetryDelivery {
            session_id: "home".into(),
            submission_id: Some(submission_id.into()),
        })
    };
    retry("submission-1").unwrap();
    assert!(store.has_delivery_marker("home", "submission-1").unwrap());
    assert!(!store.has_delivery_marker("home", "submission-2").unwrap());
    assert_eq!(handle.turn_status(), TurnStatus::DeliveryFailed);
    retry("submission-2").unwrap();
    // Read under the guard, then release it: the lock is a significant
    // drop, and holding it across the assertions serves nothing.
    let live_state = lock(&state.live);
    let live = live_state.get("home").unwrap();
    let is_completed = live.status == TurnStatus::Completed;
    let has_failure_line = live.projection.lines.iter().any(|line| {
        matches!(line, ChatLine::Status { text } if text == "chat.status_delivery_failed")
    });
    let has_artifact_line = live.projection.lines.iter().any(|line| {
        matches!(line, ChatLine::Artifact { artifact_id } if artifact_id == &receipt.artifact_id)
    });
    drop(live_state);
    assert!(is_completed);
    assert!(!has_failure_line);
    assert!(has_artifact_line);
    assert_eq!(
        store.read_payload(&receipt.artifact_id).unwrap(),
        b"# report\n"
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn startup_completes_a_prepared_session_deletion_after_crash() {
    use crate::artifact_store::PrepareArtifact;

    let root = std::env::temp_dir()
        .join(format!("flowy-session-delete-recovery-{}", next_stamp()));
    let config = LlmConfig::default();
    let observer: Arc<dyn TurnObserver> = Arc::new(UiObserver {
        state: Arc::new(HostState::new(root.clone(), None)),
    });
    let engine =
        Engine::open(root.clone(), engine_config(&config, &root), observer)
            .unwrap();
    engine
        .create_session_with_metadata(
            "home".into(),
            1,
            SessionOrigin::Home,
            Some(SessionWorkspace {
                root: root.join("workspace"),
            }),
        )
        .unwrap();
    let output = root.join("outputs").join("submission-1");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(
        output.join("report.md"),
        b"# report
",
    )
    .unwrap();
    let store = ArtifactStore::open(root.join("artifacts")).unwrap();
    let receipt = store
        .prepare(PrepareArtifact {
            source_root: output,
            relative_path: "report.md".into(),
            source_relative_path: "report.md".into(),
            conversation_import: false,
            session_id: "home".into(),
            submission_id: "submission-1".into(),
            tool_call_id: "call-1".into(),
            delivery_key: "report".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    let delivery = DeliveryCommit {
        session_id: "home".into(),
        submission_id: "submission-1".into(),
        artifact_ids: vec![receipt.artifact_id.clone()],
        completed_successfully: true,
        committed_at_ms: 1,
        origin: SessionOrigin::Home,
        origin_title_snapshot: "Home".into(),
        dependency: None,
    };
    store
        .recover_commits(std::slice::from_ref(&delivery))
        .unwrap();
    store
        .prepare_session_deletion(
            "home",
            &delivery.artifact_ids,
            std::slice::from_ref(&delivery.submission_id),
        )
        .unwrap();
    engine.remove_session("home").unwrap();
    crate::index::SessionIndex {
        active: Some("home".into()),
        sessions: vec![IndexRecord {
            id: "home".into(),
            title: "stale".into(),
            updated_at: 1,
            lines: vec![ChatLine::User {
                text: "stale row".into(),
                message_id: None,
                submission: None,
            }],
            status: TurnStatus::Completed,
            titled: true,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            pinned: false,
            archived: false,
            ..IndexRecord::default()
        }],
        ..crate::index::SessionIndex::default()
    }
    .save(&root)
    .unwrap();
    drop(store);
    drop(engine);

    let handle = AgentHandle::with_config(root.clone(), config);
    let deadline = Instant::now()
        + super::router_tests::common::effective_wait_timeout(
            Duration::from_secs(5),
        );
    while handle.is_initializing() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!handle.is_initializing());
    assert!(handle.list_sessions().is_empty());
    assert!(
        crate::index::SessionIndex::load(&root)
            .unwrap()
            .sessions
            .is_empty()
    );
    let store = handle.artifact_store().unwrap();
    assert_eq!(store.list().unwrap().as_slice(), []);
    assert!(store.get(&receipt.artifact_id).unwrap().is_none());
    assert!(store.session_deletions().unwrap().is_empty());
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn legacy_source_deletion_marker_is_migrated_to_cascade_cleanup() {
    use crate::artifact_store::PrepareArtifact;

    let root = std::env::temp_dir()
        .join(format!("flowy-session-delete-legacy-{}", next_stamp()));
    let config = LlmConfig::default();
    let state = Arc::new(HostState::new(root.clone(), None));
    let observer: Arc<dyn TurnObserver> = Arc::new(UiObserver {
        state: Arc::clone(&state),
    });
    let engine =
        Engine::open(root.clone(), engine_config(&config, &root), observer)
            .unwrap();
    let output = root.join("outputs").join("submission-legacy");
    std::fs::create_dir_all(&output).unwrap();
    std::fs::write(
        output.join("report.md"),
        b"# report
",
    )
    .unwrap();
    let store = ArtifactStore::open(root.join("artifacts")).unwrap();
    let receipt = store
        .prepare(PrepareArtifact {
            source_root: output,
            relative_path: "report.md".into(),
            source_relative_path: "report.md".into(),
            conversation_import: false,
            session_id: "legacy".into(),
            submission_id: "submission-legacy".into(),
            tool_call_id: "call-legacy".into(),
            delivery_key: "report".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    store
        .recover_commits(std::slice::from_ref(&DeliveryCommit {
            session_id: "legacy".into(),
            submission_id: "submission-legacy".into(),
            artifact_ids: vec![receipt.artifact_id.clone()],
            completed_successfully: true,
            committed_at_ms: 1,
            origin: SessionOrigin::Home,
            origin_title_snapshot: "Legacy".into(),
            dependency: None,
        }))
        .unwrap();
    std::fs::write(
        store.root().join("sources-deleted/legacy.json"),
        br#"{"schema_version":1,"session_id":"legacy","deleted_at_ms":1}"#,
    )
    .unwrap();

    let deleted = migrate_legacy_source_deletions(&store, &engine, &state);
    assert!(deleted.contains("legacy"));
    assert_eq!(store.list().unwrap().as_slice(), []);
    assert!(store.get(&receipt.artifact_id).unwrap().is_none());
    assert_eq!(store.session_deletions().unwrap().len(), 1);
    store.complete_session_deletion("legacy").unwrap();
    assert!(
        !flowy_core::fs::exists(
            store.root().join("sources-deleted/legacy.json")
        )
        .unwrap_or(false)
    );
    assert!(store.session_deletions().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn background_initialization_restores_sessions_and_announces_readiness() {
    let root =
        std::env::temp_dir().join(format!("flowy-background-{}", next_stamp()));
    let config = LlmConfig {
        api_key: None,
        ..LlmConfig::default()
    };
    let seed = AgentHandle::with_config(root.clone(), config.clone());
    let id = seed.create_home_session().unwrap();
    drop(seed);
    let handle = AgentHandle::for_studio(root.clone(), config, true);
    handle
        .apply_config(LlmConfig {
            api_key: None,
            model: "latest-model".into(),
            ..LlmConfig::default()
        })
        .unwrap();
    let deadline = Instant::now()
        + super::router_tests::common::effective_wait_timeout(
            Duration::from_secs(5),
        );
    while handle.is_initializing() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !handle.is_initializing(),
        "storage initialization did not finish"
    );
    assert_eq!(handle.active_session_id().as_deref(), Some(id.as_str()));
    assert!(handle.source_available(&id));
    assert_eq!(lock(&handle.inner.config).model, "latest-model");
    let updates = handle.drain_updates();
    assert_eq!(
        updates
            .iter()
            .filter(|update| matches!(update, AgentUpdate::Initialized))
            .count(),
        1
    );
    assert!(
        !updates
            .iter()
            .any(|update| matches!(update, AgentUpdate::StorageError))
    );
    drop(handle);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn disconnected_cloud_config_does_not_drain_receipts_into_echo() {
    let root =
        std::env::temp_dir().join(format!("flowy-cloud-gate-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            base_url: String::new(),
            model: String::new(),
            provider: "flowy".into(),
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let receipt = handle
        .accept_deferred("do not echo me before cloud catalog arrives")
        .expect("accepted");
    assert!(handle.requires_cloud_ready());
    assert!(!handle.can_run_turns());
    assert!(
        handle.run_accepted_once().expect("pump").is_none(),
        "disconnected cloud handle must keep receipts queued"
    );
    assert_eq!(handle.pending_acceptances().len(), 1);
    assert_eq!(handle.pending_acceptances()[0].id, receipt.id);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn active_llm_supports_vision_reflects_effective_config() {
    for (vision_flag, expected) in
        [(Some(true), true), (Some(false), false), (None, false)]
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-vision-flag-{}", next_stamp()));
        std::fs::create_dir(&root).unwrap();
        super::prepare_installed_bundles(&root);
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                provider: "openai".into(),
                model: "custom-model".into(),
                supports_vision: vision_flag,
                ..LlmConfig::default()
            },
        );
        assert_eq!(
            handle.active_llm_supports_vision(),
            expected,
            "supports_vision={vision_flag:?}"
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[tokio::test]
async fn create_verify_and_publish_deck_succeed_in_one_home_turn() {
    let root =
        std::env::temp_dir().join(format!("flowy-e2e-deck-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let store = ArtifactStore::open(root.join("artifacts")).unwrap();
    let delivery = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let verify_tool = crate::verify::definition(Some(delivery.clone()));
    let publish_tool =
        crate::publish_tool::definition(store.clone(), Some(delivery));

    let workspace = root.join("sessions/workspaces/s-home");
    let submission_id = format!("submission-{:032x}", 7);
    let output_root = workspace.join("outputs").join(&submission_id);
    std::fs::create_dir_all(&output_root).unwrap();
    let context = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some("s-home".into()),
        cwd: Some(workspace.display().to_string()),
        todos: None,
        submission_id: Some(submission_id),
        session_origin: SessionOrigin::Home,
        output_root: Some(output_root.clone()),
        artifact_delivery_available: true,
    };

    crate::pptx::write_deck(
        &output_root.join("deck.pptx"),
        "Q4 Review",
        &["Summary".into(), "Next steps".into()],
    )
    .unwrap();
    let verified = (verify_tool.execute)(
        ToolCallArgs {
            call_id: "c2".into(),
            name: "verify_deck".into(),
            arguments: serde_json::json!({
                "path": "deck.pptx",
                "slides": 2,
                "anchors": [
                    {"anchor": "S0-title", "value": "Q4 Review"},
                    {"anchor": "S0-body", "value": "Summary"},
                    {"anchor": "S1-title", "value": "Q4 Review · 2"},
                    {"anchor": "S1-body", "value": "Next steps"}
                ],
            }),
        },
        context.clone(),
    )
    .await;
    let flowy_agent_core::ToolExecutionResult::Success { value, .. } = verified
    else {
        panic!("verify_deck failed: {verified:?}");
    };
    assert_eq!(value["ok"], true);

    let published = (publish_tool.execute)(
        ToolCallArgs {
            call_id: "c3".into(),
            name: "publish_file".into(),
            arguments: serde_json::json!({
                "path": "deck.pptx",
                "delivery_key": "deck",
            }),
        },
        context,
    )
    .await;
    assert!(
        matches!(
            published,
            flowy_agent_core::ToolExecutionResult::Success {
                delivery: Some(_),
                ..
            }
        ),
        "publish_file must succeed after verify_deck, got {published:?}"
    );
    let _ = std::fs::remove_dir_all(root);
}
