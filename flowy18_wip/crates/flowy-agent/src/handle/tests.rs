#![allow(clippy::wildcard_imports)]
use super::guards::*;
use super::observer::*;
use super::*;

#[cfg(test)]
mod background_init_tests {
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

        let receipt =
            handle.accept_deferred("orphan prompt").expect("accepted");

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

        let receipt =
            handle.accept_deferred("hinted prompt").expect("accepted");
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
    fn the_tool_registry_advertises_the_deck_capability() {
        let registry = tool_registry(
            std::path::Path::new("."),
            std::path::Path::new("."),
            &[],
            Vec::new(),
        );
        assert!(
            registry.list().iter().any(|name| name == "create_deck"),
            "the deck tool is part of the capability registry"
        );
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
    fn empty_selection_revision_prevents_sending_home_draft_into_a_new_project()
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-context-{}", next_stamp()));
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
            Engine::open(
                root.clone(),
                engine_config(&config, &root, &root),
                observer,
            )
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
                projection: ChatProjection::from_lines(vec![
                    ChatLine::Status {
                        text: "chat.status_delivery_failed".into(),
                    },
                ]),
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
        let engine = Engine::open(
            root.clone(),
            engine_config(&config, &root, &root),
            observer,
        )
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
        let deadline = Instant::now() + Duration::from_secs(5);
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
        let engine = Engine::open(
            root.clone(),
            engine_config(&config, &root, &root),
            observer,
        )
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
        assert!(!store.root().join("sources-deleted/legacy.json").exists());
        assert!(store.session_deletions().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn background_initialization_restores_sessions_and_announces_readiness() {
        let root = std::env::temp_dir()
            .join(format!("flowy-background-{}", next_stamp()));
        let config = LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        };
        let seed = AgentHandle::with_config(root.clone(), config.clone());
        let id = seed.create_home_session().unwrap();
        drop(seed);
        let handle = AgentHandle::with_config_background(root.clone(), config);
        handle
            .apply_config(LlmConfig {
                api_key: None,
                model: "latest-model".into(),
                ..LlmConfig::default()
            })
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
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
        let root = std::env::temp_dir()
            .join(format!("flowy-cloud-gate-{}", next_stamp()));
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
        let root = std::env::temp_dir()
            .join(format!("flowy-e2e-deck-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let store = ArtifactStore::open(root.join("artifacts")).unwrap();
        let delivery =
            crate::delivery::DeliveryStore::new(root.join("delivery"));
        let create_tool = crate::pptx::definition();
        let verify_tool = crate::verify::definition(Some(delivery.clone()));
        let publish_tool =
            crate::publish_tool::definition(store.clone(), Some(delivery));

        let workspace = root.join("sessions/workspaces/s-home");
        let submission_id = format!("submission-{:032x}", 7);
        let output_root = workspace.join("outputs").join(&submission_id);
        std::fs::create_dir_all(&output_root).unwrap();
        let context = flowy_agent_core::ToolRunContext {
            signal: CancelToken::new(),
            agent_id: Some("s-home".into()),
            cwd: Some(workspace.display().to_string()),
            todos: None,
            submission_id: Some(submission_id),
            session_origin: SessionOrigin::Home,
            output_root: Some(output_root.clone()),
            artifact_delivery_available: true,
        };

        let created = (create_tool.execute)(
            ToolCallArgs {
                call_id: "c1".into(),
                name: "create_deck".into(),
                arguments: serde_json::json!({
                    "path": "deck.pptx",
                    "title": "Q4 Review",
                    "slides": ["Summary", "Next steps"],
                }),
            },
            context.clone(),
        )
        .await;
        assert!(
            matches!(
                created,
                flowy_agent_core::ToolExecutionResult::Success { .. }
            ),
            "create_deck failed: {created:?}"
        );
        assert!(output_root.join("deck.pptx").exists());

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
        let flowy_agent_core::ToolExecutionResult::Success { value, .. } =
            verified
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
            "publish_file must succeed after create_deck + verify_deck, got {published:?}"
        );
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod guard_tests {
    use super::guards::AuthorizedReadAttachments;
    use super::{
        AcceptanceQueue, AgentHandle, AgentWorkspace, CancelToken,
        ContentBlock, LlmConfig, Message, MessageSource, ReceiptState, Role,
        SessionOrigin, SessionRecord, TurnState, append_skill_listing,
        confined_to, followup_display_text, lock, model_route, next_stamp,
        path_guard, prepare_skill_prompt, promote_latest_turn_verifications,
        session_working_directory, shell_guard, skill_scope, take_file_change,
        tool_arg_key, tool_registry, tool_result_display_text,
        upsert_verification_line,
    };
    use crate::projection::{ChatLine, FileChangeKind, VerificationIssue};
    use flowy_agent_core::types::ToolCallArgs;
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};
    use serde_json::json;
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    fn args(name: &str, arguments: serde_json::Value) -> ToolCallArgs {
        ToolCallArgs {
            call_id: "call-1".into(),
            name: name.into(),
            arguments,
        }
    }

    #[test]
    fn file_tools_stay_inside_the_tool_working_directory() {
        let root = Path::new("/work");
        assert!(confined_to(root, "a/b"));
        assert!(confined_to(root, "./a/../b"));
        assert!(!confined_to(root, "../outside"));
        assert!(!confined_to(root, "/etc/passwd"));
    }

    fn shell_name() -> &'static str {
        if cfg!(windows) { "powershell" } else { "bash" }
    }

    #[test]
    fn shell_is_not_treated_as_a_file_path() {
        let root = Path::new("/work");
        let active = Arc::new(Mutex::new(HashSet::new()));
        let attachments = AuthorizedReadAttachments::default();
        for name in ["bash", "powershell"] {
            let shell = args(name, json!({ "command": "cd .. && pwd" }));
            assert_eq!(
                path_guard(root, &[], &active, &attachments, &shell),
                None
            );
        }
        let read = args("read_file", json!({ "path": "../outside" }));
        assert!(path_guard(root, &[], &active, &attachments, &read).is_some());
    }

    #[test]
    fn read_file_allows_an_absolute_local_file_outside_the_workspace() {
        let base = std::env::temp_dir().join(format!(
            "flowy-agent-abs-read-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let cwd = base.join("cwd");
        let outside = base.join("desktop");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let file = outside.join("agent build.docx");
        std::fs::write(&file, b"hello").unwrap();
        let active = Arc::new(Mutex::new(HashSet::new()));
        let read =
            args("read_file", json!({ "path": file.display().to_string() }));
        let no_att = AuthorizedReadAttachments::default();
        assert_eq!(path_guard(&cwd, &[], &active, &no_att, &read), None);
        let write =
            args("write_file", json!({ "path": file.display().to_string() }));
        let refused = path_guard(&cwd, &[], &active, &no_att, &write)
            .expect("writes stay inside the workspace");
        assert!(refused.contains("escapes"), "{refused}");
        let grep = args(
            "grep",
            json!({
                "path": file.display().to_string(),
                "pattern": "hello"
            }),
        );
        assert!(path_guard(&cwd, &[], &active, &no_att, &grep).is_some());
        let relative = args(
            "read_file",
            json!({ "path": "../desktop/agent build.docx" }),
        );
        assert!(path_guard(&cwd, &[], &active, &no_att, &relative).is_some());
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn production_registry_exposes_file_and_shell_tools_without_todos() {
        let registry = tool_registry(
            Path::new("/work"),
            Path::new("/work"),
            &[],
            Vec::new(),
        );
        let names = registry.list();
        assert!(names.iter().any(|name| name == "read_file"));
        assert!(names.iter().any(|name| name == shell_name()));
        let other = if cfg!(windows) { "bash" } else { "powershell" };
        assert!(!names.iter().any(|name| name == other));
        assert!(!names.iter().any(|name| name == "todo_write"));
    }

    fn installed_skill(scripts_enabled: bool) -> InstalledSkill {
        InstalledSkill {
            id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
            name: "demo".into(),
            description: "Demo <skill> & helpers".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: Path::new("/work/skills/demo").to_path_buf(),
            skill_path: Path::new("/work/skills/demo/SKILL.md").to_path_buf(),
            content: "---\nname: demo\n---\nUse the demo.".into(),
            auto_invoke: true,
            scripts_enabled,
            origin: InstallOrigin::Community,
            latest_version: Some("1.0.0".into()),
        }
    }

    #[test]
    fn disable_model_invocation_excludes_skill_from_auto_scope_but_allows_explicit_slash()
     {
        let mut locked = installed_skill(false);
        locked.auto_invoke = true;
        locked.disable_model_invocation = true;
        let auto_scope = skill_scope(std::slice::from_ref(&locked), Vec::new());
        assert_eq!(
            auto_scope.len(),
            0,
            "disable_model_invocation must block auto scope even when auto_invoke=true"
        );
        let explicit_scope =
            skill_scope(std::slice::from_ref(&locked), vec![locked.id.clone()]);
        assert!(explicit_scope.contains(&locked.id));
        let compiled =
            prepare_skill_prompt("/skill:demo run now", None, &[locked])
                .unwrap();
        assert!(compiled.prompt.model.contains("Use the demo."));
    }

    #[test]
    fn slash_skill_injects_full_body_and_keeps_display_text() {
        let skill = installed_skill(false);
        let compiled =
            prepare_skill_prompt("/skill:demo summarize this", None, &[skill])
                .unwrap();
        assert!(compiled.prompt.model.contains("<skill name=\"demo\""));
        assert!(compiled.prompt.model.contains("Use the demo."));
        assert_eq!(
            compiled.prompt.display.as_deref(),
            Some("/skill:demo summarize this")
        );
        assert_eq!(compiled.active_skills.len(), 1);
    }

    fn named_installed_skill(
        owner: &str,
        slug: &str,
        name: &str,
        scripts_enabled: bool,
    ) -> InstalledSkill {
        InstalledSkill {
            id: parse_skill_id(owner, slug, "1.0.0").unwrap(),
            name: name.into(),
            description: format!("{name} description"),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: Path::new(&format!("/work/skills/{owner}/{slug}"))
                .to_path_buf(),
            skill_path: Path::new(&format!(
                "/work/skills/{owner}/{slug}/SKILL.md"
            ))
            .to_path_buf(),
            content: format!("---\nname: {name}\n---\nBody for {slug}."),
            auto_invoke: true,
            scripts_enabled,
            origin: InstallOrigin::Community,
            latest_version: Some("1.0.0".into()),
        }
    }

    #[test]
    fn multi_skill_submission_deduplicates_caps_at_five_and_composes_display() {
        use flowy_agent_core::{
            MAX_SKILL_INVOCATIONS, PromptSubmission, SkillInvocationRef,
        };

        let catalog: Vec<InstalledSkill> = ["s1", "s2", "s3", "s4", "s5", "s6"]
            .into_iter()
            .map(|slug| named_installed_skill("owner", slug, slug, false))
            .collect();

        // Hybrid legacy `/skill:s2` + structured skills with duplicates and 6th distinct skill.
        let submission = PromptSubmission {
            text: "/skill:s2 combine findings".into(),
            display_text: None,
            skills: vec![
                SkillInvocationRef {
                    skill_id: "owner/s1".into(),
                    display_label: "Skill One".into(),
                },
                SkillInvocationRef {
                    skill_id: "s2".into(),
                    display_label: "Duplicate Two".into(),
                },
                SkillInvocationRef {
                    skill_id: "owner/s3@1.0.0".into(),
                    display_label: "s3".into(),
                },
                SkillInvocationRef {
                    skill_id: "s4".into(),
                    display_label: "s4".into(),
                },
                SkillInvocationRef {
                    skill_id: "owner/s5".into(),
                    display_label: "s5".into(),
                },
                SkillInvocationRef {
                    skill_id: "owner/s6".into(),
                    display_label: "s6".into(),
                },
            ],
            references: Vec::new(),
            attachments: Vec::new(),
            quote: None,
        };

        let compiled =
            prepare_skill_prompt(&submission.text, Some(&submission), &catalog)
                .expect("compile multi-skill submission");
        assert_eq!(compiled.active_skills.len(), MAX_SKILL_INVOCATIONS);
        let slugs: Vec<&str> = compiled
            .active_skills
            .iter()
            .map(|id| id.slug.as_str())
            .collect();
        // Order preserved (legacy `s2` first, then `s1`, `s3`, `s4`, `s5`), duplicate `s2` skipped, `s6` capped out.
        assert_eq!(slugs, vec!["s2", "s1", "s3", "s4", "s5"]);
        let inherited_ids: Vec<&str> = compiled
            .inherited_skills
            .iter()
            .map(|skill| skill.skill_id.as_str())
            .collect();
        assert_eq!(
            inherited_ids,
            vec![
                "owner/s2@1.0.0",
                "owner/s1@1.0.0",
                "owner/s3@1.0.0",
                "owner/s4@1.0.0",
                "owner/s5@1.0.0",
            ],
            "inherited_skills must preserve exact owner/slug@version"
        );
        assert!(compiled.prompt.model.contains("Body for s2."));
        assert!(compiled.prompt.model.contains("Body for s1."));
        assert!(compiled.prompt.model.contains("Body for s5."));
        assert!(!compiled.prompt.model.contains("Body for s6."));
        assert!(compiled.prompt.model.ends_with("combine findings"));
        assert_eq!(
            compiled.prompt.display.as_deref(),
            Some("/s2 /Skill One /s3 /s4 /s5 combine findings")
        );

        // Deferred skill-only / attachment-only submissions must read `sub.text`
        // directly without leaking synthesized `receipt.text` into `prompt.model`
        // or duplicating skill badges (`/s1 /s1`).
        let skill_only_sub = PromptSubmission {
            text: String::new(),
            display_text: None,
            skills: vec![SkillInvocationRef {
                skill_id: "owner/s1@1.0.0".into(),
                display_label: "s1".into(),
            }],
            references: Vec::new(),
            attachments: Vec::new(),
            quote: None,
        };
        let compiled_skill_only =
            prepare_skill_prompt("/s1", Some(&skill_only_sub), &catalog)
                .expect("compile deferred skill-only submission");
        assert_eq!(compiled_skill_only.prompt.display.as_deref(), Some("/s1"));
        assert!(
            !compiled_skill_only.prompt.model.ends_with("\n\n/s1"),
            "synthesized receipt.text must not leak into prompt.model: {}",
            compiled_skill_only.prompt.model
        );
        assert_eq!(followup_display_text("", Some(&skill_only_sub)), "/s1");

        let att_only_sub = PromptSubmission {
            text: String::new(),
            display_text: None,
            skills: Vec::new(),
            references: Vec::new(),
            attachments: vec![flowy_agent_core::AttachmentReference {
                path: PathBuf::from("C:/tmp/notes.txt"),
                mime: "text/plain".into(),
                display_name: "notes.txt".into(),
                byte_len: 12,
                staged: false,
            }],
            quote: None,
        };
        let compiled_att_only =
            prepare_skill_prompt("notes.txt", Some(&att_only_sub), &catalog)
                .expect("compile deferred attachment-only submission");
        assert!(
            compiled_att_only.prompt.model.is_empty(),
            "attachment-only deferred submission must not leak filename into model body: {}",
            compiled_att_only.prompt.model
        );
        assert_eq!(
            compiled_att_only.prompt.display.as_deref(),
            Some("[notes.txt]")
        );
        assert_eq!(
            followup_display_text("", Some(&att_only_sub)),
            "[notes.txt]"
        );

        let ref_only_sub = PromptSubmission {
            text: String::new(),
            display_text: None,
            skills: Vec::new(),
            references: vec![flowy_agent_core::ContextReference::ExternalUrl {
                url: "https://example.com/spec".into(),
                display_label: Some("Spec".into()),
            }],
            attachments: Vec::new(),
            quote: None,
        };
        assert_eq!(followup_display_text("", Some(&ref_only_sub)), "@Spec");

        // Explicit display_text is preserved verbatim.
        let explicit_sub = PromptSubmission {
            text: "analyze".into(),
            display_text: Some("/s1 /s2 analyze".into()),
            skills: vec![
                SkillInvocationRef {
                    skill_id: "owner/s1".into(),
                    display_label: "s1".into(),
                },
                SkillInvocationRef {
                    skill_id: "owner/s2".into(),
                    display_label: "s2".into(),
                },
            ],
            references: Vec::new(),
            attachments: Vec::new(),
            quote: None,
        };
        let compiled_explicit = prepare_skill_prompt(
            &explicit_sub.text,
            Some(&explicit_sub),
            &catalog,
        )
        .expect("explicit display");
        assert_eq!(
            compiled_explicit.prompt.display.as_deref(),
            Some("/s1 /s2 analyze")
        );

        // Unknown and ambiguous skills fail closed.
        let unknown_sub = PromptSubmission {
            text: "hi".into(),
            skills: vec![SkillInvocationRef {
                skill_id: "missing/skill".into(),
                display_label: "missing".into(),
            }],
            ..PromptSubmission::default()
        };
        assert_eq!(
            prepare_skill_prompt("hi", Some(&unknown_sub), &catalog).err(),
            Some("notice.skill_not_found")
        );
        let dup_name_catalog = vec![
            named_installed_skill("alice", "same", "shared", false),
            named_installed_skill("bob", "same", "shared", false),
        ];
        let ambig_sub = PromptSubmission {
            text: "hi".into(),
            skills: vec![SkillInvocationRef {
                skill_id: "shared".into(),
                display_label: "shared".into(),
            }],
            ..PromptSubmission::default()
        };
        assert_eq!(
            prepare_skill_prompt("hi", Some(&ambig_sub), &dup_name_catalog)
                .err(),
            Some("notice.skill_ambiguous")
        );
    }

    #[cfg(windows)]
    fn create_test_dir_link(link: &Path, target: &Path) {
        let status = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &target.to_string_lossy(),
            ])
            .status()
            .expect("invoke cmd mklink /J");
        assert!(status.success(), "mklink /J failed");
    }

    #[cfg(unix)]
    fn create_test_dir_link(link: &Path, target: &Path) {
        std::os::unix::fs::symlink(target, link).expect("create dir symlink");
    }

    #[test]
    fn authorized_attachments_allow_exact_readonly_files_and_reject_escapes() {
        use flowy_agent_core::{
            AttachmentReference, ContextReference, PromptSubmission,
        };

        let base = std::env::temp_dir().join(format!(
            "flowy-att-guard-{}-{}",
            std::process::id(),
            next_stamp()
        ));
        let data_root = base.join("data");
        let staged_dir = data_root.join("composer_staged");
        let cwd = base.join("workspace");
        let external_dir = base.join("external");
        let secret_dir = base.join("secrets");
        std::fs::create_dir_all(&staged_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&external_dir).unwrap();
        std::fs::create_dir_all(&secret_dir).unwrap();

        let allowed_file = external_dir.join("brief.txt");
        let unauthorized_sibling = external_dir.join("sibling.txt");
        let secret_file = secret_dir.join("key.txt");
        let staged_paste = staged_dir.join("paste-001.txt");
        std::fs::write(&allowed_file, "allowed external brief").unwrap();
        std::fs::write(&unauthorized_sibling, "unauthorized sibling").unwrap();
        std::fs::write(&secret_file, "top secret key").unwrap();
        std::fs::write(&staged_paste, "long pasted snippet").unwrap();
        let unwhitelisted_staged = staged_dir.join("other-session.txt");
        std::fs::write(&unwhitelisted_staged, "private staged snippet")
            .unwrap();

        // Create a junction/symlink escaping from external_dir -> secret_dir
        // and another inside composer_staged -> secret_dir.
        let ext_escape_link = external_dir.join("escape_junc");
        let staged_escape_link = staged_dir.join("staged_escape");
        create_test_dir_link(&ext_escape_link, &secret_dir);
        create_test_dir_link(&staged_escape_link, &secret_dir);

        let submission = PromptSubmission {
            text: "inspect files".into(),
            attachments: vec![
                AttachmentReference {
                    path: allowed_file.clone(),
                    mime: "text/plain".into(),
                    display_name: "brief.txt".into(),
                    byte_len: 22,
                    staged: false,
                },
                // Hostile staged attachment escaping composer_staged via junction: MUST NOT enter whitelist!
                AttachmentReference {
                    path: staged_escape_link.join("key.txt"),
                    mime: "text/plain".into(),
                    display_name: "key.txt".into(),
                    byte_len: 14,
                    staged: true,
                },
            ],
            references: vec![ContextReference::PastedSnippet {
                staging_id: "paste-001".into(),
                staged_path: Some(staged_paste.clone()),
                byte_len: 19,
                line_count: 1,
                preview: Some("long pasted".into()),
            }],
            ..PromptSubmission::default()
        };

        let whitelist = AuthorizedReadAttachments::from_submission(
            &data_root,
            "sess-test",
            Some(&submission),
        );
        let active = Arc::new(Mutex::new(HashSet::new()));

        // Positive: exact authorized external file + staged paste allowed for read_file & grep.
        for tool in ["read_file", "grep"] {
            let allow_ext = args(
                tool,
                json!({ "path": allowed_file.display().to_string() }),
            );
            assert_eq!(
                path_guard(&cwd, &[], &active, &whitelist, &allow_ext),
                None,
                "{tool} must allow explicitly authorized external file"
            );
            let allow_staged = args(
                tool,
                json!({ "path": staged_paste.display().to_string() }),
            );
            assert_eq!(
                path_guard(&cwd, &[], &active, &whitelist, &allow_staged),
                None,
                "{tool} must allow explicitly authorized composer_staged file"
            );
        }

        // Hostile: write/edit/glob on authorized file or parent dir MUST be rejected.
        for tool in ["write_file", "edit_file", "create_deck", "glob"] {
            let target = if tool == "glob" {
                external_dir.display().to_string()
            } else {
                allowed_file.display().to_string()
            };
            let denied = args(tool, json!({ "path": target }));
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &denied).is_some(),
                "{tool} must be denied on outside-workspace attachments"
            );
        }

        // Hostile: unauthorized sibling, secret file, and ancestor junction escape
        // stay rejected for grep (while read_file preserves #598 host-file access
        // outside composer_staged).
        for outside_path in [
            unauthorized_sibling.display().to_string(),
            secret_file.display().to_string(),
            ext_escape_link.join("key.txt").display().to_string(),
        ] {
            let grep_denied = args(
                "grep",
                json!({ "path": outside_path, "pattern": "secret" }),
            );
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &grep_denied)
                    .is_some(),
                "grep must fail-closed on unauthorized outside path: {outside_path}"
            );
        }

        // Hostile: unwhitelisted composer_staged file, staged junction escape,
        // leaf junction, UNC/device prefixes (rejected on all platforms), traversal.
        for hostile_path in [
            unwhitelisted_staged.display().to_string(),
            staged_escape_link.join("key.txt").display().to_string(),
            ext_escape_link.display().to_string(),
            r"\\attacker\share\brief.txt".to_owned(),
            r"\\.\NUL".to_owned(),
            r"\\?\UNC\attacker\share\brief.txt".to_owned(),
            r"\??\C:\Windows\win.ini".to_owned(),
            "//attacker/share/brief.txt".to_owned(),
            "../secrets/key.txt".to_owned(),
        ] {
            let read_hostile =
                args("read_file", json!({ "path": hostile_path }));
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &read_hostile)
                    .is_some(),
                "must fail-closed on unauthorized staged or escaped path: {hostile_path}"
            );
        }
        #[cfg(unix)]
        {
            let unix_dev_null =
                args("read_file", json!({ "path": "/dev/null" }));
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &unix_dev_null)
                    .is_some(),
                "must reject Unix device special file /dev/null"
            );
        }

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cross_session_managed_attachments_are_rejected_for_staged_and_external_submissions()
     {
        use crate::handle::append_submission_context_to_prompt;
        use flowy_agent_core::{
            AttachmentReference, ContextReference, PromptSubmission, PromptTurn,
        };

        let base = std::env::temp_dir().join(format!(
            "flowy-cross-session-att-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let data_root = base.join("data");
        let staged_dir = data_root.join("composer_staged");
        let sess_a_dir = data_root.join("session_attachments").join("sess-A");
        let sess_b_dir = data_root.join("session_attachments").join("sess-B");
        let cwd = base.join("workspace");
        std::fs::create_dir_all(&staged_dir).unwrap();
        std::fs::create_dir_all(&sess_a_dir).unwrap();
        std::fs::create_dir_all(&sess_b_dir).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let sess_a_secret = sess_a_dir.join("a_secret.txt");
        let sess_b_owned = sess_b_dir.join("b_owned.txt");
        let draft_file = staged_dir.join("draft.txt");
        std::fs::write(&sess_a_secret, "SESSION_A_SECRET").unwrap();
        std::fs::write(&sess_b_owned, "SESSION_B_OWNED").unwrap();
        std::fs::write(&draft_file, "COMPOSER_DRAFT").unwrap();

        let active = Arc::new(Mutex::new(HashSet::new()));
        let hostile_sub = PromptSubmission {
            text: "inspect".into(),
            references: vec![ContextReference::PastedSnippet {
                staging_id: "cross-paste".into(),
                staged_path: Some(sess_a_secret.clone()),
                byte_len: 16,
                line_count: 1,
                preview: None,
            }],
            attachments: vec![
                AttachmentReference {
                    path: sess_a_secret.clone(),
                    mime: "text/plain".into(),
                    display_name: "a_secret_staged.txt".into(),
                    byte_len: 16,
                    staged: true,
                },
                AttachmentReference {
                    path: sess_a_secret.clone(),
                    mime: "text/plain".into(),
                    display_name: "a_secret_ext.txt".into(),
                    byte_len: 16,
                    staged: false,
                },
                AttachmentReference {
                    path: draft_file.clone(),
                    mime: "text/plain".into(),
                    display_name: "draft_ext.txt".into(),
                    byte_len: 14,
                    staged: false,
                },
                AttachmentReference {
                    path: sess_b_owned.clone(),
                    mime: "text/plain".into(),
                    display_name: "b_owned_ext.txt".into(),
                    byte_len: 15,
                    staged: false,
                },
                AttachmentReference {
                    path: sess_b_owned.clone(),
                    mime: "text/plain".into(),
                    display_name: "b_owned_staged.txt".into(),
                    byte_len: 15,
                    staged: true,
                },
            ],
            ..PromptSubmission::default()
        };

        let whitelist = AuthorizedReadAttachments::from_submission(
            &data_root,
            "sess-B",
            Some(&hostile_sub),
        );
        for tool in ["read_file", "grep"] {
            let deny_other = args(
                tool,
                json!({ "path": sess_a_secret.display().to_string() }),
            );
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &deny_other)
                    .is_some(),
                "{tool} must reject sess-A attachment on sess-B (staged or staged=false)"
            );
            let deny_draft_as_ext =
                args(tool, json!({ "path": draft_file.display().to_string() }));
            assert!(
                path_guard(&cwd, &[], &active, &whitelist, &deny_draft_as_ext)
                    .is_some(),
                "{tool} must reject composer_staged passed with staged=false"
            );
            let allow_owned = args(
                tool,
                json!({ "path": sess_b_owned.display().to_string() }),
            );
            assert_eq!(
                path_guard(&cwd, &[], &active, &whitelist, &allow_owned),
                None,
                "{tool} must allow sess-B's own staged=true session_attachment"
            );
        }

        let mut prompt = PromptTurn::plain("inspect");
        append_submission_context_to_prompt(
            &mut prompt,
            &data_root,
            "sess-B",
            &hostile_sub,
            &HashMap::new(),
        );
        assert!(
            !prompt.model.contains("a_secret.txt")
                && !prompt.model.contains("a_secret_staged.txt")
                && !prompt.model.contains("a_secret_ext.txt")
                && !prompt.model.contains("draft_ext.txt")
                && !prompt.model.contains("b_owned_ext.txt"),
            "SubmissionContext must exclude cross-session and non-staged managed files: {}",
            prompt.model
        );
        assert!(
            prompt.model.contains("b_owned_staged.txt"),
            "SubmissionContext must retain sess-B's own staged attachment: {}",
            prompt.model
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn submission_context_resolves_explicit_knowledge_only_and_falls_back_to_excerpt()
     {
        use crate::handle::append_submission_context_to_prompt;
        use flowy_agent_core::{
            ContextReference, PromptSubmission, PromptTurn,
        };
        let mut bodies = HashMap::new();
        bodies.insert(
            "local-abc".to_owned(),
            "Full company tone guidelines: keep sentences crisp.".to_owned(),
        );
        let root = std::env::temp_dir();

        // 1. Non-empty knowledge catalog MUST inject 0 bytes when unreferenced.
        let plain_sub = PromptSubmission {
            text: "Hello world".into(),
            ..PromptSubmission::default()
        };
        let mut plain_prompt = PromptTurn::plain("Hello world");
        append_submission_context_to_prompt(
            &mut plain_prompt,
            &root,
            "sess-1",
            &plain_sub,
            &bodies,
        );
        assert_eq!(plain_prompt.model, "Hello world");

        // 2. Explicitly `@`-mentioned KnowledgeEntry resolves full body on demand.
        let ref_sub = PromptSubmission {
            text: "Draft intro using @Tone".into(),
            references: vec![ContextReference::KnowledgeEntry {
                entry_id: "local-abc".into(),
                source_kind: Some("profile_local".into()),
                name: Some("Tone".into()),
                usage: Some("Copywriting".into()),
                excerpt: Some("Short excerpt".into()),
            }],
            ..PromptSubmission::default()
        };
        let mut ref_prompt = PromptTurn::plain("Draft intro using @Tone");
        append_submission_context_to_prompt(
            &mut ref_prompt,
            &root,
            "sess-1",
            &ref_sub,
            &bodies,
        );
        assert!(ref_prompt.model.contains("knowledge_entry: id=local-abc"));
        assert!(
            ref_prompt.model.contains(
                "Full company tone guidelines: keep sentences crisp."
            )
        );

        // 3. Deleted entry from live map degrades cleanly to persisted excerpt.
        let mut fallback_prompt = PromptTurn::plain("Draft intro using @Tone");
        append_submission_context_to_prompt(
            &mut fallback_prompt,
            &root,
            "sess-1",
            &ref_sub,
            &HashMap::new(),
        );
        assert!(fallback_prompt.model.contains("Short excerpt"));
    }

    #[test]
    fn available_skill_listing_is_xml_escaped() {
        let listing = append_skill_listing("base", &[installed_skill(false)]);
        assert!(listing.starts_with("base\n\n"));
        assert!(listing.contains("<available_skills>"));
        assert!(listing.contains("Demo &lt;skill&gt; &amp; helpers"));
        assert!(listing.contains("/work/skills/demo/SKILL.md"));
    }

    #[test]
    fn shell_is_blocked_until_active_skill_scripts_are_enabled() {
        let skill = installed_skill(false);
        let active = Arc::new(Mutex::new(HashSet::from([skill.id.clone()])));
        let shell = args(shell_name(), json!({ "command": "echo hi" }));
        assert!(
            shell_guard(std::slice::from_ref(&skill), &active, &shell)
                .is_some()
        );
        let mut enabled = skill;
        enabled.scripts_enabled = true;
        assert!(shell_guard(&[enabled], &active, &shell).is_none());
    }

    #[test]
    fn auto_listed_skills_are_in_shell_scope() {
        let skill = installed_skill(false);
        let active = Arc::new(Mutex::new(skill_scope(
            std::slice::from_ref(&skill),
            Vec::new(),
        )));
        let shell = args(shell_name(), json!({ "command": "echo hi" }));
        assert!(active.lock().unwrap().contains(&skill.id));
        assert!(shell_guard(&[skill], &active, &shell).is_some());
    }

    #[test]
    fn reading_or_grepping_a_skill_marks_it_active_and_allows_its_root() {
        let base = std::env::temp_dir().join(format!(
            "flowy-agent-skill-guard-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let cwd = base.join("cwd");
        let skill_root = base.join("skill");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&skill_root).unwrap();
        std::fs::write(skill_root.join("SKILL.md"), "body").unwrap();
        let mut skill = installed_skill(false);
        skill.root = skill_root.clone();
        skill.skill_path = skill_root.join("SKILL.md");
        let active = Arc::new(Mutex::new(HashSet::new()));
        let attachments = AuthorizedReadAttachments::default();
        let read = args(
            "read_file",
            json!({ "path": skill.skill_path.display().to_string() }),
        );
        assert_eq!(
            path_guard(&cwd, &[skill.clone()], &active, &attachments, &read),
            None
        );
        assert!(active.lock().unwrap().contains(&skill.id));

        let grep_active = Arc::new(Mutex::new(HashSet::new()));
        let grep = args(
            "grep",
            json!({
                "path": skill_root.display().to_string(),
                "pattern": "body"
            }),
        );
        assert_eq!(
            path_guard(
                &cwd,
                &[skill.clone()],
                &grep_active,
                &attachments,
                &grep
            ),
            None
        );
        assert!(grep_active.lock().unwrap().contains(&skill.id));
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn session_workspace_overrides_default_tool_directory() {
        let root = Path::new("/flowy-data");
        let workspace = AgentWorkspace {
            project_id: "project-a".into(),
            root: Path::new("/work/project-a").to_path_buf(),
        };
        assert_eq!(
            session_working_directory(root, Some(&workspace)),
            workspace.root,
        );
        assert_eq!(
            session_working_directory(root, None),
            root.join("sessions").join("cwd"),
        );
    }

    #[test]
    fn publish_tool_result_uses_ui_key_without_changing_other_tools() {
        let payload = r#"{"status":"staged","message":"File staged.","ui_key":"chat.publish.staged"}"#;
        assert_eq!(
            tool_result_display_text("publish_file", payload),
            "chat.publish.staged"
        );
        assert_eq!(tool_result_display_text("write_file", payload), payload);
    }

    #[test]
    fn file_change_counts_changed_lines_for_edits() {
        let args = Mutex::new(HashMap::new());
        args.lock().expect("lock").insert(
            tool_arg_key("s", "c1"),
            json!({
                "path": "src/a.rs",
                "old_string": "a\nb\nc",
                "new_string": "a\nB\nc",
            }),
        );
        let edit = take_file_change(&args, "s", "c1", Path::new("/work"))
            .expect("edit change");
        assert!(edit.path.ends_with("a.rs"), "path={}", edit.path);
        assert_eq!(edit.kind, FileChangeKind::Update);
        assert_eq!((edit.added, edit.removed), (1, 1));
        assert!(!edit.binary);
        // The cached arguments are dropped once the row is built.
        assert!(
            take_file_change(&args, "s", "c1", Path::new("/work")).is_none()
        );
    }

    #[test]
    fn file_change_reports_only_additions_for_whole_file_writes() {
        let args = Mutex::new(HashMap::new());
        args.lock().expect("lock").insert(
            tool_arg_key("s", "c2"),
            json!({ "path": "new.md", "content": "one\ntwo\n" }),
        );
        let write = take_file_change(&args, "s", "c2", Path::new("/work"))
            .expect("write change");
        assert_eq!(write.kind, FileChangeKind::Add);
        assert_eq!((write.added, write.removed), (2, 0));
    }

    #[test]
    fn relative_tool_paths_resolve_against_the_session_directory() {
        let args = Mutex::new(HashMap::new());
        args.lock().expect("lock").insert(
            tool_arg_key("s", "c3"),
            json!({ "path": "notes/a.md", "content": "x\n" }),
        );
        let change = take_file_change(&args, "s", "c3", Path::new("/work"))
            .expect("change");
        assert!(change.path.contains("notes"), "path={}", change.path);
        assert!(change.path.ends_with("a.md"));
    }

    #[test]
    fn blank_tool_paths_produce_no_row() {
        let args = Mutex::new(HashMap::new());
        args.lock().expect("lock").insert(
            tool_arg_key("s", "c4"),
            json!({ "path": "   ", "content": "x" }),
        );
        assert!(
            take_file_change(&args, "s", "c4", Path::new("/work")).is_none()
        );
    }

    #[test]
    fn deck_tools_cannot_escape_the_working_directory() {
        let root = Path::new("/work");
        let active = Arc::new(Mutex::new(HashSet::new()));
        let attachments = AuthorizedReadAttachments::default();
        for tool in ["create_deck", "verify_deck", "verify_artifact"] {
            let escaped = args(tool, json!({ "path": "../outside.pptx" }));
            assert!(
                path_guard(root, &[], &active, &attachments, &escaped)
                    .is_some(),
                "{tool} must reject parent traversal"
            );
            let inside = args(tool, json!({ "path": "outputs/sub/deck.pptx" }));
            assert_eq!(
                path_guard(root, &[], &active, &attachments, &inside),
                None
            );
        }
    }

    #[test]
    fn verification_cards_supersede_older_failures_and_pin_above_artifacts() {
        let mut lines = vec![
            ChatLine::User {
                text: "Build Q3 deck".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Verification {
                report_id: "report-fail".into(),
                artifact_path: "outputs/sub/q3-east.pptx".into(),
                artifact_hash: "aaaa1111".into(),
                ok: false,
                issues: vec![VerificationIssue {
                    code: "ANCHOR_MISSING".into(),
                    field: "S0-title".into(),
                }],
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        ];
        upsert_verification_line(
            &mut lines,
            ChatLine::Verification {
                report_id: "report-pass".into(),
                artifact_path: "outputs\\sub\\q3-east.pptx".into(),
                artifact_hash: "bbbb2222".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        );
        lines.push(ChatLine::Assistant {
            text: "Summary table".into(),
            message_id: None,
        });
        lines.push(ChatLine::Artifact {
            artifact_id: "art-1".into(),
        });

        promote_latest_turn_verifications(&mut lines);

        let verification_count = lines
            .iter()
            .filter(|line| matches!(line, ChatLine::Verification { .. }))
            .count();
        assert_eq!(
            verification_count, 1,
            "older failed verification must be superseded by the latest pass"
        );
        assert!(matches!(lines[1], ChatLine::Assistant { .. }));
        assert!(matches!(
            &lines[2],
            ChatLine::Verification {
                report_id,
                ok: true,
                ..
            } if report_id == "report-pass"
        ));
        assert!(matches!(
            &lines[3],
            ChatLine::Artifact { artifact_id } if artifact_id == "art-1"
        ));
    }

    #[test]
    fn crash_after_engine_commit_reconciles_receipt_without_rerunning_while_user_only_stays_retryable()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-crash-reconcile-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        handle.set_origin_for_new_sessions(SessionOrigin::Home);
        let receipt = handle
            .accept_deferred("complete once then crash before journal")
            .expect("accept");
        let run = handle.run_accepted_once().expect("claim").expect("claimed");
        for _ in 0..200 {
            if !handle.has_busy_session() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!handle.has_busy_session());
        // Simulate process crash AFTER engine committed history, BEFORE
        // `finish_accepted(true)` wrote `Completed` to acceptance/journal.jsonl.
        drop(handle);

        // Also simulate a second receipt whose engine session crashed right
        // after `Engine::prepare` wrote only the User message (status=Running).
        let queue = AcceptanceQueue::new(root.clone());
        let user_only = queue
            .accept(None, "crashed after prepare", 1_000)
            .expect("accept second");
        let _ = queue
            .take(&user_only.id, "attempt-prep-only", 1_100, 1)
            .expect("take second");
        let _ = queue
            .bind(
                &user_only.id,
                "attempt-prep-only",
                "s-prep-only",
                "submission-prep-only",
                1_110,
            )
            .expect("bind second");
        let mut index =
            flowy_agent_core::SessionIndex::load(&root).expect("load history");
        index.upsert(SessionRecord {
            id: "s-prep-only".into(),
            status: TurnState::Running,
            messages: vec![Message {
                id: "submission-prep-only".into(),
                role: Role::User,
                content: vec![ContentBlock::text("crashed after prepare")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            }],
            origin: SessionOrigin::Home,
            ..SessionRecord::default()
        });
        index.save(&root).expect("save history");

        // Reopen a fresh handle: `boot()` must reconcile receipt 1 to Completed
        // without re-running it, and must NOT mark user-only receipt 2 done.
        let reopened = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        assert_eq!(
            reopened.receipt_state(&receipt.id),
            Some(ReceiptState::Completed),
            "committed engine turn must reconcile to Completed on restart"
        );
        assert_eq!(
            reopened.receipt_state(&user_only.id),
            Some(ReceiptState::Retrying),
            "user-only pre-run prompt must never be mistaken for a committed turn"
        );
        let pending_ids: Vec<String> = reopened
            .pending_acceptances()
            .into_iter()
            .map(|item| item.id)
            .collect();
        assert_eq!(pending_ids, vec![user_only.id]);

        // Verify original session history was not duplicated by a rerun.
        let restored_history =
            flowy_agent_core::SessionIndex::load(&root).expect("reload");
        let committed_session = restored_history
            .get(&run.session_id)
            .expect("original session");
        let user_msgs = committed_session
            .messages
            .iter()
            .filter(|msg| msg.role == Role::User)
            .count();
        assert_eq!(user_msgs, 1, "committed receipt must execute exactly once");

        drop(reopened);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn override_deliver_artifact_rejects_swapped_file_after_failed_report() {
        let root = std::env::temp_dir()
            .join(format!("flowy-override-tamper-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        handle.set_origin_for_new_sessions(SessionOrigin::Home);
        let session_id = handle.create_home_session().expect("home session");
        let workspace_root = lock(&handle.inner.engine)
            .as_ref()
            .and_then(|engine| engine.session(&session_id))
            .and_then(|record| record.workspace.map(|ws| ws.root))
            .expect("home workspace");
        let deck = workspace_root
            .join("outputs")
            .join("sub-1")
            .join("deck.pptx");
        std::fs::create_dir_all(deck.parent().unwrap()).unwrap();
        std::fs::write(&deck, b"PK\x03\x04original-failed-deck").unwrap();

        let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
        let report = gate
            .record_report(
                &deck,
                vec![crate::delivery::Issue {
                    code: "STRUCTURE".to_owned(),
                    field: "brief_min_slides".to_owned(),
                }],
                1_000,
            )
            .expect("record failed report");

        // Swap the bytes on disk after the failed verification card opened.
        std::fs::write(&deck, b"PK\x03\x04tampered-after-card-opened").unwrap();

        let err = handle
            .override_deliver_artifact(
                &session_id,
                &report.id,
                &deck.display().to_string(),
            )
            .expect_err(
                "override must reject bytes changed after the failed report",
            );
        assert_eq!(err, "chat.publish.not_verified");
        let artifacts = handle
            .artifact_store()
            .expect("store")
            .list()
            .expect("list");
        assert_eq!(artifacts.len(), 0);
        let events =
            std::fs::read_to_string(root.join("delivery").join("events.jsonl"))
                .unwrap_or_default();
        assert!(!events.contains("deliver_override"));
        assert!(!events.contains("\"deliver\""));

        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn disabled_semantic_verify_makes_zero_cloud_requests() {
        let listener =
            std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
        let addr = listener.local_addr().expect("addr");
        listener.set_nonblocking(true).expect("nonblocking");

        let root = std::env::temp_dir()
            .join(format!("flowy-l3-disclosure-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: Some("test-key".to_owned()),
                base_url: format!("http://{addr}/v1"),
                model: "test-model".to_owned(),
                provider: "openai".to_owned(),
                ..LlmConfig::default()
            },
        );
        handle.set_semantic_verify_enabled(false);
        assert!(!handle.semantic_verify_enabled());

        let deck = root.join("deck.pptx");
        crate::pptx::write_deck(&deck, "T", &["one".to_owned()]).unwrap();
        let store = crate::delivery::DeliveryStore::new(root.join("delivery"));
        let semantic = handle.semantic_verify_enabled().then(|| {
            crate::semantic_verify::SemanticContext {
                brief: "T".to_owned(),
                route: model_route(&lock(&handle.inner.config)),
                api_key: "test-key".to_owned(),
            }
        });
        let tool = crate::verify::definition_with_semantic_and_contract(
            Some(store),
            semantic,
            None,
        );
        let context = flowy_agent_core::ToolRunContext {
            signal: CancelToken::new(),
            agent_id: Some("s-l3".to_owned()),
            cwd: Some(root.display().to_string()),
            todos: None,
            submission_id: Some("sub-l3".to_owned()),
            session_origin: SessionOrigin::Home,
            output_root: None,
            artifact_delivery_available: true,
        };
        let args = ToolCallArgs {
            call_id: "call-l3-off".to_owned(),
            name: "verify_deck".to_owned(),
            arguments: serde_json::json!({
                "path": "deck.pptx",
                "slides": 1,
                "anchors": [
                    {"anchor": "S0-title", "value": "T"},
                    {"anchor": "S0-body", "value": "one"},
                ],
            }),
        };
        let rt = tokio::runtime::Runtime::new().expect("rt");
        let result = rt.block_on((tool.execute)(args, context));
        assert!(matches!(
            result,
            flowy_agent_core::ToolExecutionResult::Success { .. }
        ));
        assert!(
            matches!(
                listener.accept(),
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
            ),
            "disabling host semantic verification must make zero outbound requests"
        );

        drop(rt);
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn confined_to_blocks_nonexistent_child_under_escaping_link() {
        let root = std::env::temp_dir()
            .join(format!("flowy-confined-escape-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let workspace = root.join("workspace");
        let outside = root.join("outside");
        std::fs::create_dir_all(&workspace).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let link = workspace.join("escape_link");
        #[cfg(windows)]
        let linked = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                &link.display().to_string(),
                &outside.display().to_string(),
            ])
            .status()
            .is_ok_and(|status| status.success());
        #[cfg(unix)]
        let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();

        assert!(linked, "test fixture must create directory link");
        // Multi-level non-existent path inside the link must be rejected!
        assert!(
            !confined_to(&workspace, "escape_link/new_sub/evil.txt"),
            "escaping link with non-existent descendant must not pass confined_to"
        );
        // Symlink + `..` traversal must resolve link before folding `..` so
        // `escape_link/../anything` never collapses back inside `workspace`.
        assert!(
            !confined_to(&workspace, "escape_link/../escaped_sibling.txt"),
            "symlink followed by parent traversal must not collapse inside workspace"
        );
        // Windows reserved device names must always be refused.
        assert!(!confined_to(&workspace, "CON"));
        assert!(!confined_to(&workspace, "subdir/NUL.txt"));
        assert!(!confined_to(&workspace, "COM1"));
        // Normal non-existent multi-level path inside workspace must still pass.
        assert!(confined_to(&workspace, "outputs/new_sub/good.txt"));

        #[cfg(windows)]
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn shell_policy_guard_blocks_dangerous_commands_and_allows_workspace_work()
    {
        let cwd = Path::new("workspace");
        for blocked in [
            ("bash", "tccutil reset All com.flowy.app"),
            ("bash", "rm -rf /"),
            ("powershell", "Remove-Item -Recurse -Force C:\\Windows"),
            (
                "powershell",
                "Get-Content $env:APPDATA\\Flowy\\Flowy\\data\\auth\\session.json",
            ),
        ] {
            let args = ToolCallArgs {
                call_id: "c-block".to_owned(),
                name: blocked.0.to_owned(),
                arguments: serde_json::json!({ "command": blocked.1 }),
            };
            assert!(
                super::shell_policy_guard(cwd, &args).is_some(),
                "expected shell_policy_guard to block {blocked:?}"
            );
        }
        for allowed in [
            ("powershell", "Write-Output 'ok'"),
            ("bash", "rm -rf ./tmp_out"),
        ] {
            let args = ToolCallArgs {
                call_id: "c-allow".to_owned(),
                name: allowed.0.to_owned(),
                arguments: serde_json::json!({ "command": allowed.1 }),
            };
            assert_eq!(
                super::shell_policy_guard(cwd, &args),
                None,
                "expected shell_policy_guard to allow {allowed:?}"
            );
        }
    }

    #[test]
    fn dropping_handle_while_autonomous_drain_runs_never_panics_runtime() {
        let root = std::env::temp_dir()
            .join(format!("flowy-rt-drop-safety-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        handle.set_autonomous_drain(true);
        handle
            .accept_deferred("queued right before immediate handle drop")
            .expect("accept");
        // Drop immediately while autonomous drain worker task may still hold a
        // strong `Arc<AgentRuntime>` upgrade inside Tokio worker threads.
        drop(handle);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_needs_attention_clears_after_turn_2_succeeds_and_flags_partial()
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-attention-turns-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let session = handle.create_home_session().expect("session");
        {
            let lines = vec![
                ChatLine::User {
                    text: "Turn 1".into(),
                    message_id: None,
                    submission: None,
                },
                ChatLine::Verification {
                    report_id: "r1".into(),
                    artifact_path: "outputs/sub-1/deck.pptx".into(),
                    artifact_hash: "aaaa".into(),
                    ok: false,
                    issues: vec![VerificationIssue {
                        code: "STRUCTURE".into(),
                        field: "slides".into(),
                    }],
                    semantic_hint: None,
                    override_used: false,
                    provenance_warnings: Vec::new(),
                    source_session_id: None,
                },
            ];
            lock(&handle.inner.state.live)
                .get_mut(&session)
                .expect("live session")
                .projection
                .lines = lines;
        }
        assert!(handle.session_needs_attention(&session));

        // Turn 2 succeeds cleanly -> latest turn has no failed card.
        {
            let turn2 = [
                ChatLine::User {
                    text: "Turn 2 fix".into(),
                    message_id: None,
                    submission: None,
                },
                ChatLine::Verification {
                    report_id: "r2".into(),
                    artifact_path: "outputs/sub-2/deck.pptx".into(),
                    artifact_hash: "bbbb".into(),
                    ok: true,
                    issues: Vec::new(),
                    semantic_hint: None,
                    override_used: false,
                    provenance_warnings: Vec::new(),
                    source_session_id: None,
                },
            ];
            lock(&handle.inner.state.live)
                .get_mut(&session)
                .expect("live session")
                .projection
                .lines
                .extend(turn2);
        }
        assert!(
            !handle.session_needs_attention(&session),
            "Turn 1 failure must not keep attention badge stuck after Turn 2 passes"
        );

        // Latest submission Partial without failed card still needs attention.
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        engine
            .set_submission_outcome(
                &session,
                "submission-partial-1",
                flowy_agent_core::SubmissionOutcome::Partial {
                    missing: vec!["budget.xlsx".into()],
                },
            )
            .expect("set outcome");
        assert!(handle.session_needs_attention(&session));

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn boot_emits_receipt_updates_after_initialized_and_releases_stale_lease() {
        let root = std::env::temp_dir()
            .join(format!("flowy-boot-order-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let queue = AcceptanceQueue::new(root.clone());
        let now = super::now_ms();
        let stale = queue.accept(None, "crashed in flight", now).unwrap();
        queue
            .take(&stale.id, "dead-proc-att", now, 60_000)
            .unwrap()
            .unwrap();

        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let updates = handle.drain_updates();
        let init_pos = updates
            .iter()
            .position(|u| matches!(u, super::AgentUpdate::Initialized))
            .expect("Initialized emitted");
        let receipt_pos = updates
            .iter()
            .position(|u| {
                matches!(
                    u,
                    super::AgentUpdate::Receipt {
                        id,
                        state: ReceiptState::Retrying
                    } if id == &stale.id
                )
            })
            .expect("stale lease released to Retrying on boot");
        assert!(
            receipt_pos > init_pos,
            "boot receipt updates must arrive strictly after AgentUpdate::Initialized"
        );
        assert_eq!(
            handle.receipt_state(&stale.id),
            Some(ReceiptState::Retrying)
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn disambiguation_card_survives_restart_and_resolves_only_selected_object()
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-s1-disambig-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let wait_idle = |handle: &AgentHandle, sid: &str| {
            for _ in 0..200 {
                if !handle.session_status(sid).is_busy() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("session {sid} remained busy");
        };

        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid = handle.create_home_session().unwrap();
        // Turn 1: BASE contract (xlsx + pptx, 30万, 2026-11-27)
        handle
            .submit_chat(
                101,
                "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
            )
            .unwrap();
        wait_idle(&handle, &sid);
        // Turn 2: Pending proposal recorded as Record (must not mutate 30万)
        handle
            .submit_chat(
                102,
                "会议记录：客户口头提到报价可考虑 35 万元，尚待确认，先别改正式文件。",
            )
            .unwrap();
        wait_idle(&handle, &sid);
        // Turn 3: Twin PPT added
        handle
            .submit_chat(
                103,
                "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
            )
            .unwrap();
        wait_idle(&handle, &sid);
        // Turn 4: Ambiguous edit -> must park in WaitingForUser WITHOUT running a worker
        handle
            .submit_chat(104, "把刚才那份的报价改成 32 万元。")
            .unwrap();
        assert_eq!(
            handle.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        // Retrying the exact same submission id is idempotent (no duplicate card or user bubble).
        let lines_before_retry = handle.session_lines(&sid).len();
        assert_eq!(
            handle
                .submit_chat(104, "把刚才那份的报价改成 32 万元。")
                .unwrap(),
            sid
        );
        assert_eq!(handle.session_pending_cards(&sid).len(), 1);
        assert_eq!(handle.session_lines(&sid).len(), lines_before_retry);
        // Sending a brand-new fresh message while a PendingCard exists must be refused.
        assert_eq!(
            handle.submit_chat(105, "再补充一个新需求"),
            Err("notice.card_pending")
        );
        assert!(!handle.has_busy_session());
        assert!(handle.session_needs_attention(&sid));
        let cards = handle.session_pending_cards(&sid);
        assert_eq!(cards.len(), 1);
        let (card_id, ppt1_id, ppt2_id, xlsx_id) = match &cards[0] {
            super::PendingCard::Disambiguation {
                card_id,
                options,
                impact_boundary,
                ..
            } => {
                assert_eq!(
                    options.len(),
                    3,
                    "2 PPTs + 1 XLSX, Record excluded"
                );
                assert!(impact_boundary.contains("只改所选"));
                let p1 = options
                    .iter()
                    .find(|o| o.label == "青禾项目报价汇报.pptx")
                    .unwrap()
                    .object_id
                    .clone();
                let p2 = options
                    .iter()
                    .find(|o| o.label == "青禾项目内部讨论稿.pptx")
                    .unwrap()
                    .object_id
                    .clone();
                let x = options
                    .iter()
                    .find(|o| o.extension == "xlsx")
                    .unwrap()
                    .object_id
                    .clone();
                (card_id.clone(), p1, p2, x)
            }
            other @ super::PendingCard::ToolApproval { .. } => {
                panic!("expected Disambiguation card, got {other:?}")
            }
        };

        // Bind a queued receipt to this WaitingForUser session to prove boot
        // protects its lease from being forcibly released/requeued.
        let queue = AcceptanceQueue::new(root.clone());
        let now = super::now_ms();
        let pinned_receipt = queue
            .accept(Some(&sid), "deferred while waiting", now)
            .unwrap();
        queue
            .take(&pinned_receipt.id, "wait-att", now, 120_000)
            .unwrap()
            .unwrap();
        queue
            .bind(&pinned_receipt.id, "wait-att", &sid, "sub-wait", now)
            .unwrap();

        // Graceful shutdown must NOT cancel a WaitingForUser session.
        handle.prepare_shutdown_with_timeout(std::time::Duration::from_millis(
            200,
        ));
        assert_eq!(
            handle.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        drop(handle);

        // Cold restart must restore WaitingForUser + PendingCard + protect lease.
        let reopened = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        assert_eq!(
            reopened.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        assert_eq!(reopened.session_pending_cards(&sid).len(), 1);
        assert_eq!(
            reopened.receipt_state(&pinned_receipt.id),
            Some(ReceiptState::Running),
            "WaitingForUser session's lease must not be forcibly released at boot"
        );

        // Invalid object_id is rejected fail-closed.
        assert_eq!(
            reopened.apply_card_action(super::CardAction::ResolveCard {
                session_id: sid.clone(),
                card_id: card_id.clone(),
                selection: super::CardSelection::Disambiguate {
                    object_ids: vec!["record-nonexistent".to_owned()],
                },
            }),
            Err("notice.card_selection_invalid")
        );

        // Resolve card selecting ONLY PPT #1 -> resumes and isolates sibling objects.
        let outcome = reopened
            .apply_card_action(super::CardAction::ResolveCard {
                session_id: sid.clone(),
                card_id: card_id.clone(),
                selection: super::CardSelection::Disambiguate {
                    object_ids: vec![ppt1_id.clone()],
                },
            })
            .expect("resolve disambiguation card");
        assert_eq!(
            outcome,
            super::CardActionOutcome::CardResolved {
                card_id,
                resumed: true,
            }
        );
        wait_idle(&reopened, &sid);
        assert_eq!(reopened.session_pending_cards(&sid), Vec::new());

        let engine = lock(&reopened.inner.engine).clone().expect("engine");
        let rec = engine.session(&sid).expect("session record");
        let wc = rec.work_contract.expect("work contract");
        assert_eq!(
            wc.confirmed_facts_for(&ppt1_id)
                .get("quote")
                .map(String::as_str),
            Some("32万")
        );
        assert_eq!(
            wc.confirmed_facts_for(&ppt2_id)
                .get("quote")
                .map(String::as_str),
            Some("30万")
        );
        assert_eq!(
            wc.confirmed_facts_for(&xlsx_id)
                .get("quote")
                .map(String::as_str),
            Some("30万")
        );
        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn canonical_tool_args_hash_is_order_independent_sha256() {
        let a = serde_json::json!({
            "b": 2,
            "a": { "z": true, "y": "hello" },
            "command": "rm -rf ./outputs"
        });
        let b = serde_json::json!({
            "command": "rm -rf ./outputs",
            "a": { "y": "hello", "z": true },
            "b": 2
        });
        let c = serde_json::json!({
            "command": "rm -rf ./other",
            "a": { "y": "hello", "z": true },
            "b": 2
        });
        let hash_a = super::canonical_tool_args_hash("bash", &a);
        let hash_b = super::canonical_tool_args_hash("bash", &b);
        let hash_c = super::canonical_tool_args_hash("bash", &c);
        assert_eq!(hash_a.len(), 64, "must be full SHA-256 hex digest");
        assert_eq!(hash_a, hash_b);
        assert_ne!(hash_a, hash_c);
        assert_ne!(hash_a, super::canonical_tool_args_hash("powershell", &a));
    }

    #[test]
    fn branch_heartbeat_updates_strictly_on_real_events_and_never_fabricates_progress()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s3-heartbeat-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid = handle.create_home_session().unwrap();
        assert_eq!(handle.session_heartbeat(&sid), None);

        use flowy_agent_core::TurnObserver as _;
        let observer = super::UiObserver {
            state: Arc::clone(&handle.inner.state),
        };
        observer.tool_start(
            &sid,
            "c1",
            "read_file",
            &serde_json::json!({"path": "brief.md"}),
        );
        let snap1 = handle
            .session_heartbeat(&sid)
            .expect("heartbeat after tool_start");
        assert_eq!(snap1.last_completed, None);
        assert!(snap1.awaiting_evidence);
        assert!(snap1.current_action.contains("read_file"));
        // Repeated reads with zero new events must return the exact same snapshot.
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert_eq!(handle.session_heartbeat(&sid), Some(snap1));

        observer.tool_end(&sid, "c1", "read_file", "ok", false);
        let snap2 = handle
            .session_heartbeat(&sid)
            .expect("heartbeat after tool_end");
        assert_eq!(snap2.last_completed.as_deref(), Some("read_file"));
        assert!(snap2.last_completed_at_ms.is_some());
        assert!(!snap2.awaiting_evidence);

        observer.finished(&sid, flowy_agent_core::LoopOutcome::Completed);
        let snap3 = handle
            .session_heartbeat(&sid)
            .expect("heartbeat preserved after finish");
        assert_eq!(snap3.last_completed.as_deref(), Some("read_file"));
        assert_eq!(snap3.current_action, "");
        assert_eq!(snap3.next_check_hint, None);
        assert!(!snap3.awaiting_evidence);

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_card_action_rolls_back_card_status_and_grants_when_resume_fails()
    {
        let root = std::env::temp_dir()
            .join(format!("flowy-card-rollback-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid = handle.create_home_session().unwrap();
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        let card = super::PendingCard::ToolApproval {
            card_id: "approval-rollback-1".into(),
            created_at_ms: 100,
            tool_name: "bash".into(),
            target_summary: "bash".into(),
            args_hash: "a".repeat(64),
            risk_reason: "destructive".into(),
            command_preview: "rm -rf ./deliverables".into(),
        };
        engine.park_pending_card(&sid, card, None).unwrap();
        lock(&handle.inner.state.live).get_mut(&sid).unwrap().status =
            super::TurnStatus::WaitingForUser;

        // Force `submit_message_targeted_locked` to fail with storage error.
        *lock(&handle.inner.state.load_failed) = true;

        assert_eq!(
            handle.apply_card_action(super::CardAction::ResolveCard {
                session_id: sid.clone(),
                card_id: "approval-rollback-1".into(),
                selection: super::CardSelection::ApproveTool {
                    args_hash: "a".repeat(64),
                },
            }),
            Err("notice.session_storage_failed")
        );
        assert_eq!(handle.session_pending_cards(&sid).len(), 1);
        assert_eq!(
            handle.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        assert!(
            lock(&handle.inner.state.approved_tool_calls)
                .get(&sid)
                .is_none_or(Vec::is_empty),
            "failed ApproveTool resume must roll back approved_tool_calls grant"
        );

        assert_eq!(
            handle.apply_card_action(super::CardAction::ResolveCard {
                session_id: sid.clone(),
                card_id: "approval-rollback-1".into(),
                selection: super::CardSelection::DenyTool {
                    reason: Some("nope".into()),
                },
            }),
            Err("notice.session_storage_failed")
        );
        assert_eq!(handle.session_pending_cards(&sid).len(), 1);
        assert_eq!(
            handle.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        assert!(
            !lock(&handle.inner.state.denied_tool_turns).contains_key(&sid),
            "failed DenyTool resume must roll back denied_tool_turns"
        );

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn unconsumed_tool_approval_expires_and_user_denied_blocks_all_non_readonly_tools()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-approval-expiry-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid = handle.create_home_session().unwrap();
        let state = Arc::clone(&handle.inner.state);

        // 1) Unconsumed approved_tool_calls must clear on finished, stop_settled, and waiting_for_user.
        use flowy_agent_core::TurnObserver as _;
        let observer = super::UiObserver {
            state: Arc::clone(&state),
        };
        for event in 0..3 {
            lock(&state.approved_tool_calls)
                .entry(sid.clone())
                .or_default()
                .push(super::ApprovedToolGrant::host(
                    "bash".into(),
                    "f".repeat(64),
                ));
            match event {
                0 => observer
                    .finished(&sid, flowy_agent_core::LoopOutcome::Completed),
                1 => observer.stop_settled(
                    &sid,
                    &flowy_agent_core::StopHandoffManifest::default(),
                ),
                _ => observer.waiting_for_user(
                    &sid,
                    &super::PendingCard::ToolApproval {
                        card_id: "c-exp".into(),
                        created_at_ms: 1,
                        tool_name: "bash".into(),
                        target_summary: "bash".into(),
                        args_hash: "e".repeat(64),
                        risk_reason: "risk".into(),
                        command_preview: "rm -rf ./out".into(),
                    },
                ),
            }
            assert!(
                !lock(&state.approved_tool_calls).contains_key(&sid),
                "approved_tool_calls must expire at turn boundary #{event}"
            );
        }

        // 2) Turn-scoped UserDenied uses a read-only allowlist so publish_file
        //    and any future mutating tool are blocked while read_file/verify_deck stay allowed.
        lock(&state.denied_tool_turns)
            .insert(sid.clone(), "user rejected delete".into());
        let hook = super::build_pre_tool_hook(super::PreToolHookSpec {
            claim: None,
            submission_id: None,
            expected_task_version: None,
            dependency_context: None,
            staging_output: None,
            session_id: sid,
            cwd: root.clone(),
            origin: flowy_agent_core::SessionOrigin::Home,
            state: Arc::clone(&state),
            registry: super::ToolRegistry::new(),
            providers: Vec::new(),
            mounted_provenance: std::collections::HashMap::new(),
            process_nonce: "test-nonce".into(),
            force_reconfirm_tools: std::collections::BTreeSet::new(),
        });
        for blocked_tool in [
            "publish_file",
            "write_file",
            "edit_file",
            "bash",
            "powershell",
            "create_deck",
            "future_mutating_tool",
        ] {
            assert!(
                matches!(
                    hook("test-call", blocked_tool, &serde_json::json!({})),
                    flowy_agent_core::PreToolDecision::Deny { ref reason }
                        if reason.contains("USER_DENIED")
                ),
                "UserDenied must block non-readonly tool {blocked_tool}"
            );
        }
        for allowed_tool in [
            "read_file",
            "glob",
            "grep",
            "ls",
            "list_dir",
            "find_files",
            "verify_deck",
            "verify_artifact",
        ] {
            assert_eq!(
                hook("test-call", allowed_tool, &serde_json::json!({})),
                flowy_agent_core::PreToolDecision::Allow,
                "UserDenied must keep read-only tool {allowed_tool} allowed"
            );
        }

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn revise_active_contract_reports_waiting_for_disambiguation_on_ambiguous_prompt()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-revise-ambig-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let wait_idle = |handle: &AgentHandle, sid: &str| {
            for _ in 0..200 {
                if !handle.session_status(sid).is_busy() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("session {sid} remained busy");
        };
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid = handle.create_home_session().unwrap();
        handle
            .submit_chat(
                201,
                "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27",
            )
            .unwrap();
        wait_idle(&handle, &sid);
        handle
            .submit_chat(
                202,
                "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
            )
            .unwrap();
        wait_idle(&handle, &sid);

        handle
            .submit_chat(203, "把刚才那份的报价改成 32 万元。")
            .expect("ambiguous submit parks disambiguation card");
        assert_eq!(
            handle.session_status(&sid),
            super::TurnStatus::WaitingForUser
        );
        let cards = handle.session_pending_cards(&sid);
        assert!(
            cards.iter().any(|card| matches!(
                card,
                flowy_agent_core::PendingCard::Disambiguation { card_id, .. }
                    if !card_id.is_empty()
            )),
            "ambiguous follow-up must park PendingCard::Disambiguation, got {cards:?}"
        );

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn queued_disambiguation_does_not_starve_other_sessions_and_multicard_resolves_sequentially()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-disambig-queue-multicard-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let wait_idle = |handle: &AgentHandle, sid: &str| {
            for _ in 0..200 {
                if !handle.session_status(sid).is_busy() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("session {sid} remained busy");
        };
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let sid_a = handle.create_home_session().unwrap();
        handle
            .submit_chat(
                301,
                "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27",
            )
            .unwrap();
        wait_idle(&handle, &sid_a);
        handle
            .submit_chat(
                302,
                "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
            )
            .unwrap();
        wait_idle(&handle, &sid_a);

        // Queue an ambiguous follow-up on session A AND an independent task
        // for a new session (no active selection). Autonomous drain must park A
        // on disambiguation and STILL drain the independent receipt cleanly.
        let r_ambig = handle
            .accept_deferred("把刚才那份的报价改成 32 万元。")
            .expect("accept ambiguous");
        handle.clear_active().unwrap();
        let r_other = handle
            .accept_deferred("总结一下今天的会议纪要")
            .expect("accept independent");
        handle.set_autonomous_drain(true);

        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            let a_waiting = handle.session_status(&sid_a)
                == super::TurnStatus::WaitingForUser;
            let other_done = handle.receipt_state(&r_other.id)
                == Some(flowy_agent_core::ReceiptState::Completed);
            if a_waiting && other_done {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(
            handle.receipt_state(&r_ambig.id),
            Some(flowy_agent_core::ReceiptState::Completed)
        );
        assert_eq!(
            handle.session_status(&sid_a),
            super::TurnStatus::WaitingForUser
        );
        assert_eq!(
            handle.receipt_state(&r_other.id),
            Some(flowy_agent_core::ReceiptState::Completed),
            "parking a disambiguation card must not starve queued receipts for other sessions"
        );

        // Park a second card on session A and verify resolving card #1 keeps
        // WaitingForUser (`resumed: false`) instead of launching a turn while
        // card #2 is still pending.
        let first_card = handle.session_pending_cards(&sid_a)[0].clone();
        let flowy_agent_core::PendingCard::Disambiguation {
            card_id: first_id,
            options,
            ..
        } = &first_card
        else {
            panic!("expected disambiguation card, got {first_card:?}");
        };
        let first_id = first_id.clone();
        let first_opt = options[0].object_id.clone();
        let engine = super::lock(&handle.inner.engine).clone().unwrap();
        engine
            .park_pending_card(
                &sid_a,
                flowy_agent_core::PendingCard::ToolApproval {
                    card_id: "card-second-approval".into(),
                    created_at_ms: 99,
                    tool_name: "bash".into(),
                    target_summary: "bash".into(),
                    args_hash: "hash-second".into(),
                    risk_reason: "risk".into(),
                    command_preview: "rm -rf ./deliverables".into(),
                },
                None,
            )
            .unwrap();
        let outcome = handle
            .apply_card_action(super::CardAction::ResolveCard {
                session_id: sid_a.clone(),
                card_id: first_id.clone(),
                selection: super::CardSelection::Disambiguate {
                    object_ids: vec![first_opt],
                },
            })
            .expect("resolve first of two cards");
        assert_eq!(
            outcome,
            super::CardActionOutcome::CardResolved {
                card_id: first_id,
                resumed: false,
            }
        );
        assert_eq!(
            handle.session_status(&sid_a),
            super::TurnStatus::WaitingForUser
        );
        assert_eq!(handle.session_pending_cards(&sid_a).len(), 1);

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rename_pin_archive_survive_index_deletion_and_history_rebuild() {
        let root = std::env::temp_dir()
            .join(format!("flowy-rename-pin-archive-{}", next_stamp()));
        let cfg = || LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        };
        let handle = AgentHandle::with_config(root.clone(), cfg());

        let sid_a = handle.create_session().unwrap();
        let sid_b = handle.create_session().unwrap();
        assert_eq!(
            handle.rename_session(&sid_a, "   "),
            Err("chat.rename_empty")
        );
        handle.rename_session(&sid_a, "Q3 销售复盘").unwrap();
        handle.set_session_pinned(&sid_a, true).unwrap();
        handle.set_session_archived(&sid_b, true).unwrap();

        let listed = handle.list_sessions();
        assert_eq!(listed[0].id, sid_a, "pinned session must sort first");
        assert_eq!(listed[0].title, "Q3 销售复盘");
        assert!(listed[0].pinned && !listed[0].archived);
        let b_row = listed.iter().find(|s| s.id == sid_b).unwrap();
        assert!(!b_row.pinned && b_row.archived);
        drop(handle);

        // Falsification test (Attack Point #2): delete derived index.json and
        // boot purely from authoritative history.json.
        let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));
        let rebooted = AgentHandle::with_config(root.clone(), cfg());

        let restored = rebooted.list_sessions();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored[0].id, sid_a);
        assert_eq!(restored[0].title, "Q3 销售复盘");
        assert!(restored[0].pinned && !restored[0].archived);
        let b_restored = restored.iter().find(|s| s.id == sid_b).unwrap();
        assert!(!b_restored.pinned && b_restored.archived);

        drop(rebooted);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_sessions_and_preview_strip_markdown_and_match_body() {
        let root = std::env::temp_dir()
            .join(format!("flowy-search-sessions-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );

        let sid_weather = handle.create_session().unwrap();
        handle.rename_session(&sid_weather, "今日天气").unwrap();
        let sid_deck = handle.create_session().unwrap();
        handle.rename_session(&sid_deck, "季度汇报 PPT").unwrap();
        handle.set_session_pinned(&sid_deck, true).unwrap();

        {
            let mut live = super::lock(&handle.inner.state.live);
            live.get_mut(&sid_weather).unwrap().projection.lines.push(
                ChatLine::Assistant {
                    text: "北京现在**只有 1.2 ℃**、体感偏冷，记得穿外套。"
                        .into(),
                    message_id: None,
                },
            );
            live.get_mut(&sid_deck).unwrap().projection.lines.push(
                ChatLine::Assistant {
                    text: "已生成 [Q3 销售汇报](file:///deck.pptx) 共 12 页。"
                        .into(),
                    message_id: None,
                },
            );
        }

        let preview = handle.session_preview(&sid_weather).unwrap();
        assert!(
            !preview.contains("**"),
            "preview must strip raw markdown bold markers: {preview}"
        );
        assert!(preview.contains("只有 1.2 ℃"));

        let body_hits = handle.search_sessions("体感偏冷", 10);
        assert_eq!(body_hits.len(), 1);
        assert_eq!(body_hits[0].session_id, sid_weather);
        assert!(
            body_hits[0]
                .snippet
                .as_deref()
                .is_some_and(|s| s.contains("体感偏冷") && !s.contains("**"))
        );

        let title_hits = handle.search_sessions("季度汇报", 10);
        assert_eq!(title_hits.len(), 1);
        assert_eq!(title_hits[0].session_id, sid_deck);
        assert!(title_hits[0].pinned);

        let empty_hits = handle.search_sessions("", 10);
        assert_eq!(
            empty_hits[0].session_id, sid_deck,
            "pinned session leads empty query"
        );

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manual_rename_locks_out_pending_auto_title_and_bounds_retries() {
        let root = std::env::temp_dir()
            .join(format!("flowy-auto-title-lockout-{}", next_stamp()));
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );

        let sid = handle.create_session().unwrap();
        if let Some(session) =
            super::lock(&handle.inner.state.live).get_mut(&sid)
        {
            session.auto_title_pending = true;
            session.auto_title_attempts = 1;
        }
        handle.rename_session(&sid, "手写最终标题").unwrap();
        let (title, titled, pending, in_flight) = {
            let live = super::lock(&handle.inner.state.live);
            let session = live.get(&sid).unwrap();
            let out = (
                session.title.clone(),
                session.titled,
                session.auto_title_pending,
                session.auto_title_in_flight,
            );
            drop(live);
            out
        };
        assert_eq!(title, "手写最终标题");
        assert!(titled);
        assert!(!pending);
        assert!(!in_flight);

        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod s4_concurrency_tests {
    use super::*;
    use std::collections::HashSet;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread;
    use std::time::{Duration, Instant};

    struct PromptGate {
        inner: Mutex<GateState>,
        cv: Condvar,
    }

    #[derive(Default)]
    struct GateState {
        arrived: Vec<String>,
        released: HashSet<String>,
        release_all: bool,
    }

    impl PromptGate {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                inner: Mutex::new(GateState::default()),
                cv: Condvar::new(),
            })
        }

        fn enter_and_wait(&self, key: &str) {
            let mut guard = self.inner.lock().unwrap();
            guard.arrived.push(key.to_owned());
            self.cv.notify_all();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !guard.release_all && !guard.released.contains(key) {
                let remaining =
                    deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let (next, _) = self.cv.wait_timeout(guard, remaining).unwrap();
                guard = next;
            }
            drop(guard);
        }

        fn wait_for_arrivals(&self, expected: usize, timeout: Duration) {
            let mut guard = self.inner.lock().unwrap();
            let deadline = Instant::now() + timeout;
            while guard.arrived.len() < expected {
                let remaining =
                    deadline.saturating_duration_since(Instant::now());
                assert!(
                    !remaining.is_zero(),
                    "timed out waiting for {expected} prompt arrivals; saw {:?}",
                    guard.arrived
                );
                let (next, _) = self.cv.wait_timeout(guard, remaining).unwrap();
                guard = next;
            }
            drop(guard);
        }

        fn release(&self, key: &str) {
            self.inner.lock().unwrap().released.insert(key.to_owned());
            self.cv.notify_all();
        }

        fn release_all(&self) {
            self.inner.lock().unwrap().release_all = true;
            self.cv.notify_all();
        }

        fn arrived_count(&self) -> usize {
            self.inner.lock().unwrap().arrived.len()
        }
    }

    struct ConcurrentSseServer {
        address: SocketAddr,
        stopped: Arc<AtomicBool>,
        gate: Arc<PromptGate>,
        in_flight: Arc<AtomicUsize>,
        max_in_flight: Arc<AtomicUsize>,
        accept_thread: Option<thread::JoinHandle<()>>,
    }

    impl ConcurrentSseServer {
        fn start(
            gate: Arc<PromptGate>,
            held_prompts: Vec<&'static str>,
        ) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stopped = Arc::new(AtomicBool::new(false));
            let in_flight = Arc::new(AtomicUsize::new(0));
            let max_in_flight = Arc::new(AtomicUsize::new(0));
            let held: Arc<HashSet<String>> =
                Arc::new(held_prompts.into_iter().map(str::to_owned).collect());

            let stopped_c = Arc::clone(&stopped);
            let gate_c = Arc::clone(&gate);
            let in_flight_c = Arc::clone(&in_flight);
            let max_in_flight_c = Arc::clone(&max_in_flight);
            let accept_thread = thread::spawn(move || {
                while !stopped_c.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut socket, _)) => {
                            if stopped_c.load(Ordering::SeqCst) {
                                break;
                            }
                            let _ = socket.set_nonblocking(false);
                            let gate_w = Arc::clone(&gate_c);
                            let in_flight_w = Arc::clone(&in_flight_c);
                            let max_w = Arc::clone(&max_in_flight_c);
                            let held_w = Arc::clone(&held);
                            thread::spawn(move || {
                                let Some(req) = read_http_json(&mut socket)
                                else {
                                    return;
                                };
                                let has_tools = req["tools"]
                                    .as_array()
                                    .is_some_and(|t| !t.is_empty());
                                if !has_tools {
                                    let _ = write_sse_text(
                                        &mut socket,
                                        "Sidecar title",
                                    );
                                    return;
                                }
                                let prompt = extract_last_user_text(&req);
                                let current = in_flight_w
                                    .fetch_add(1, Ordering::SeqCst)
                                    + 1;
                                max_w.fetch_max(current, Ordering::SeqCst);
                                if held_w.contains(&prompt) {
                                    gate_w.enter_and_wait(&prompt);
                                }
                                let _ = write_sse_text(
                                    &mut socket,
                                    &format!("done:{prompt}"),
                                );
                                in_flight_w.fetch_sub(1, Ordering::SeqCst);
                            });
                        }
                        Err(err)
                            if err.kind() == std::io::ErrorKind::WouldBlock =>
                        {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });

            Self {
                address,
                stopped,
                gate,
                in_flight,
                max_in_flight,
                accept_thread: Some(accept_thread),
            }
        }

        fn config(&self) -> LlmConfig {
            LlmConfig {
                api_key: Some("s4-concurrency-test-token".into()),
                provider: "openai".into(),
                model: "s4-test-model".into(),
                base_url: format!("http://{}/v1", self.address),
                ..LlmConfig::default()
            }
        }
    }

    impl Drop for ConcurrentSseServer {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::SeqCst);
            self.gate.release_all();
            let _ = TcpStream::connect(self.address);
            if let Some(handle) = self.accept_thread.take() {
                let _ = handle.join();
            }
        }
    }

    fn read_http_json(socket: &mut TcpStream) -> Option<serde_json::Value> {
        socket.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
        let mut bytes = Vec::new();
        let header_end = loop {
            if let Some(idx) =
                bytes.windows(4).position(|window| window == b"\r\n\r\n")
            {
                break idx + 4;
            }
            let mut buf = [0_u8; 4096];
            let n = socket.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            bytes.extend_from_slice(&buf[..n]);
        };
        let headers = std::str::from_utf8(&bytes[..header_end]).ok()?;
        let content_len = headers.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })?;
        while bytes.len() < header_end + content_len {
            let mut buf = [0_u8; 4096];
            let n = socket.read(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        serde_json::from_slice(&bytes[header_end..header_end + content_len])
            .ok()
    }

    fn extract_last_user_text(req: &serde_json::Value) -> String {
        req["messages"]
            .as_array()
            .and_then(|msgs| {
                msgs.iter().rev().find_map(|msg| {
                    (msg["role"].as_str() == Some("user"))
                        .then(|| msg["content"].as_str())
                        .flatten()
                        .map(str::to_owned)
                })
            })
            .unwrap_or_default()
    }

    fn write_sse_text(
        socket: &mut TcpStream,
        text: &str,
    ) -> std::io::Result<()> {
        let chunk = serde_json::json!({
            "id": "s4-chunk",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "s4-test-model",
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant", "content": text },
                "finish_reason": null
            }]
        });
        let finish = serde_json::json!({
            "id": "s4-chunk",
            "object": "chat.completion.chunk",
            "created": 1,
            "model": "s4-test-model",
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": "stop"
            }]
        });
        write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {chunk}\n\ndata: {finish}\n\ndata: [DONE]\n\n"
        )?;
        socket.flush()
    }

    fn create_project_session(
        handle: &AgentHandle,
        project_id: &str,
        dir: PathBuf,
    ) -> String {
        std::fs::create_dir_all(&dir).unwrap();
        handle.set_workspace_for_new_sessions(Some(AgentWorkspace {
            project_id: project_id.to_owned(),
            root: dir,
        }));
        handle.set_origin_for_new_sessions(SessionOrigin::Project {
            project_id: Some(project_id.to_owned()),
        });
        handle.create_session().expect("create project session")
    }

    fn wait_receipt_state(
        handle: &AgentHandle,
        receipt_id: &str,
        expected: ReceiptState,
        timeout: Duration,
    ) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if handle.receipt_state(receipt_id) == Some(expected) {
                return;
            }
            thread::sleep(Duration::from_millis(15));
        }
        panic!(
            "receipt {receipt_id} did not reach {expected:?}; current={:?}",
            handle.receipt_state(receipt_id)
        );
    }

    #[test]
    fn concurrent_different_workspaces_run_simultaneously_without_blocking() {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-diff-ws-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(
            Arc::clone(&gate),
            vec!["work-alpha", "work-beta"],
        );
        let handle = AgentHandle::with_config(root.clone(), server.config());
        assert_eq!(handle.max_concurrent_works(), 3);

        let sid_a = create_project_session(&handle, "p-a", root.join("proj-a"));
        let r_a = handle.accept_deferred("work-alpha").unwrap();
        let sid_b = create_project_session(&handle, "p-b", root.join("proj-b"));
        let r_b = handle.accept_deferred("work-beta").unwrap();

        handle.set_autonomous_drain(true);
        // Both distinct workspaces must enter the provider concurrently!
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        assert!(
            server.max_in_flight.load(Ordering::SeqCst) >= 2,
            "two distinct workspaces must execute simultaneously, max_in_flight={}",
            server.max_in_flight.load(Ordering::SeqCst)
        );
        assert_eq!(handle.active_claim_count(), 2);
        let claimed = handle.active_claimed_session_ids();
        assert!(claimed.contains(&sid_a));
        assert!(claimed.contains(&sid_b));

        gate.release_all();
        wait_receipt_state(
            &handle,
            &r_a.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        wait_receipt_state(
            &handle,
            &r_b.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);
        assert!(!handle.has_active_claim());

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn same_workspace_two_sessions_serialize_writes_and_second_runs_after_first_releases()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-same-ws-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let shared = root.join("shared-proj");
        std::fs::create_dir_all(&shared).unwrap();
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(
            Arc::clone(&gate),
            vec!["shared-1", "shared-2"],
        );
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let _sid_a =
            create_project_session(&handle, "p-shared", shared.clone());
        let r1 = handle.accept_deferred("shared-1").unwrap();
        // Use an alternate spelling of the exact same directory to prove path
        // normalization enforces mutual exclusion.
        let _sid_b =
            create_project_session(&handle, "p-shared", shared.join("."));
        let r2 = handle.accept_deferred("shared-2").unwrap();

        handle.set_autonomous_drain(true);
        gate.wait_for_arrivals(1, Duration::from_secs(5));
        // Give autonomous drain ample time to attempt starting R2 if broken.
        thread::sleep(Duration::from_millis(120));
        assert_eq!(
            server.max_in_flight.load(Ordering::SeqCst),
            1,
            "same-workspace sessions must strictly serialize writes"
        );
        assert_eq!(handle.active_claim_count(), 1);
        assert_eq!(handle.receipt_state(&r2.id), Some(ReceiptState::Queued));
        assert_eq!(
            handle.receipt_by_id(&r2.id).unwrap().attempts,
            0,
            "waiting on a locked workspace must not inflate receipt attempts"
        );

        gate.release("shared-1");
        wait_receipt_state(
            &handle,
            &r1.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        // Releasing R1's WorkspaceLease must immediately wake R2!
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        assert_eq!(server.max_in_flight.load(Ordering::SeqCst), 1);
        gate.release("shared-2");
        wait_receipt_state(
            &handle,
            &r2.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn head_of_line_locked_workspace_does_not_starve_independent_workspace_receipt()
     {
        let root =
            std::env::temp_dir().join(format!("flowy-s4-hol-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let proj_a = root.join("proj-a");
        let proj_b = root.join("proj-b");
        let gate = PromptGate::new();
        let server =
            ConcurrentSseServer::start(Arc::clone(&gate), vec!["holder-a"]);
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let sid_a1 = create_project_session(&handle, "p-a", proj_a.clone());
        let sid_a2 = create_project_session(&handle, "p-a", proj_a);
        let sid_b = create_project_session(&handle, "p-b", proj_b);

        // Hold proj-a via sid_a1.
        handle.select_session(&sid_a1).unwrap();
        let r_hold = handle.accept_deferred("holder-a").unwrap();
        handle.set_autonomous_drain(true);
        gate.wait_for_arrivals(1, Duration::from_secs(5));

        // Enqueue R_blocked (head-of-line, same locked proj-a) BEFORE R_free (proj-b).
        handle.select_session(&sid_a2).unwrap();
        let r_blocked = handle.accept_deferred("blocked-a2").unwrap();
        handle.select_session(&sid_b).unwrap();
        let r_free = handle.accept_deferred("free-b").unwrap();

        // R_free must finish promptly even while holder-a still locks proj-a!
        wait_receipt_state(
            &handle,
            &r_free.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(
            handle.receipt_state(&r_blocked.id),
            Some(ReceiptState::Queued),
            "blocked head-of-line receipt must remain queued while proj-a is locked"
        );
        assert_eq!(
            handle.receipt_by_id(&r_blocked.id).unwrap().attempts,
            0,
            "skipped head-of-line receipt must suffer zero attempt inflation"
        );

        gate.release("holder-a");
        wait_receipt_state(
            &handle,
            &r_hold.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        wait_receipt_state(
            &handle,
            &r_blocked.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.receipt_by_id(&r_blocked.id).unwrap().attempts, 1);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_one_concurrent_work_leaves_sibling_work_running_to_completion() {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-cancel-sib-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(
            Arc::clone(&gate),
            vec!["cancel-slot-a", "keep-slot-b"],
        );
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let _sid_a = handle.create_home_session().unwrap();
        let r_a = handle.accept_deferred("cancel-slot-a").unwrap();
        let sid_b = handle.create_home_session().unwrap();
        let r_b = handle.accept_deferred("keep-slot-b").unwrap();

        handle.set_autonomous_drain(true);
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        assert_eq!(handle.active_claim_count(), 2);

        let cancel_outcome = handle
            .cancel_task(TaskTarget::Receipt(r_a.id.clone()))
            .expect("cancel receipt A");
        assert_eq!(cancel_outcome, CancelOutcome::Cancelled);
        assert_eq!(
            handle.receipt_state(&r_a.id),
            Some(ReceiptState::Cancelled)
        );
        assert_eq!(
            handle.active_claim_count(),
            1,
            "cancelling slot A must preserve sibling claim B"
        );
        assert_eq!(handle.active_claimed_session_ids(), vec![sid_b.clone()]);
        assert_eq!(handle.session_status(&sid_b), TurnStatus::Running);

        gate.release("keep-slot-b");
        wait_receipt_state(
            &handle,
            &r_b.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);
        assert!(handle.session_lines(&sid_b).iter().any(|line| matches!(
            line,
            ChatLine::Assistant { text, .. } if text.contains("done:keep-slot-b")
        )));

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn backoff_receipt_in_free_workspace_wakes_while_long_task_holds_other_slot()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-backoff-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let gate = PromptGate::new();
        let server =
            ConcurrentSseServer::start(Arc::clone(&gate), vec!["long-slot-a"]);
        let handle = AgentHandle::with_config(root.clone(), server.config());
        handle.set_max_concurrent_works_for_test(2);

        let sid_a = create_project_session(&handle, "p-a", root.join("proj-a"));
        let sid_b = create_project_session(&handle, "p-b", root.join("proj-b"));

        // Start the long-running task on proj-a first so cold setup and HTTP
        // arrival finish before the backoff clock starts ticking.
        handle.select_session(&sid_a).unwrap();
        let r_long = handle.accept_deferred("long-slot-a").unwrap();
        handle.set_autonomous_drain(true);
        gate.wait_for_arrivals(1, Duration::from_secs(5));
        assert_eq!(handle.active_claim_count(), 1);

        // Now seed a Retrying receipt on free proj-b with a fresh 350ms backoff
        // window and re-kick the autonomous drain so it schedules its sleep
        // timer while long-slot-a holds slot 1.
        let queue = AcceptanceQueue::new(root.clone());
        let now = now_ms();
        let r_backoff =
            queue.accept(Some(&sid_b), "backoff-slot-b", now).unwrap();
        let _ = queue
            .take(&r_backoff.id, "att-prev", now, 5_000)
            .unwrap()
            .unwrap();
        assert!(queue.release(&r_backoff.id, "att-prev", now, 350).unwrap());
        assert_eq!(
            handle.receipt_state(&r_backoff.id),
            Some(ReceiptState::Retrying)
        );
        handle.set_autonomous_drain(true);

        // While long-slot-a STILL holds slot 1, backoff-slot-b MUST wake up
        // on its own timer and complete in slot 2 without starvation!
        wait_receipt_state(
            &handle,
            &r_backoff.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(
            handle.receipt_state(&r_long.id),
            Some(ReceiptState::Running),
            "long task on slot 1 should still be running when backoff task finishes"
        );
        assert_eq!(server.in_flight.load(Ordering::SeqCst), 1);

        gate.release("long-slot-a");
        wait_receipt_state(
            &handle,
            &r_long.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn direct_submit_and_queued_receipt_share_same_workspace_lock() {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-direct-queue-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let shared = root.join("shared-direct");
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(
            Arc::clone(&gate),
            vec!["direct-writer", "queued-writer"],
        );
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let sid_direct =
            create_project_session(&handle, "p-shared", shared.clone());
        let sid_queued = create_project_session(&handle, "p-shared", shared);

        // Launch a direct foreground submit_chat on sid_direct.
        handle.select_session(&sid_direct).unwrap();
        handle.submit_chat(701, "direct-writer").unwrap();
        gate.wait_for_arrivals(1, Duration::from_secs(5));

        // Direct submit_chat on a second session sharing the same directory
        // must be refused fail-closed while the first holds the write lock.
        handle.select_session(&sid_queued).unwrap();
        assert_eq!(
            handle.submit_chat(702, "direct-contender"),
            Err("notice.agent_busy")
        );

        // Queue a receipt for sid_queued and enable autonomous drain: it must
        // respect the direct turn's WorkspaceLease and NOT run concurrently!
        let r_queued = handle.accept_deferred("queued-writer").unwrap();
        handle.set_autonomous_drain(true);
        thread::sleep(Duration::from_millis(120));
        assert_eq!(
            gate.arrived_count(),
            1,
            "queued receipt must wait while direct submit_chat holds workspace lock"
        );
        assert_eq!(
            handle.receipt_state(&r_queued.id),
            Some(ReceiptState::Queued)
        );
        assert_eq!(handle.receipt_by_id(&r_queued.id).unwrap().attempts, 0);
        assert_eq!(server.max_in_flight.load(Ordering::SeqCst), 1);

        // Once the direct turn completes and drops its WorkspaceLease, it must
        // kick autonomous drain and start queued-writer immediately.
        gate.release("direct-writer");
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        assert_eq!(
            server.max_in_flight.load(Ordering::SeqCst),
            1,
            "direct and queued writers on the same workspace must never overlap"
        );
        gate.release("queued-writer");
        wait_receipt_state(
            &handle,
            &r_queued.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn nested_parent_and_child_workspaces_serialize_writes_while_sibling_prefixes_run_concurrently()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-nested-ws-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let parent = root.join("monorepo");
        let child = parent.join("packages").join("app");
        let sibling = root.join("monorepo-2");
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(
            Arc::clone(&gate),
            vec!["parent-write", "child-write"],
        );
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let sid_parent = create_project_session(&handle, "p-root", parent);
        let sid_child = create_project_session(&handle, "p-child", child);
        let sid_sibling = create_project_session(&handle, "p-sib", sibling);

        handle.select_session(&sid_parent).unwrap();
        let r_parent = handle.accept_deferred("parent-write").unwrap();
        handle.set_autonomous_drain(true);
        gate.wait_for_arrivals(1, Duration::from_secs(5));

        // Enqueue nested child BEFORE sibling prefix `monorepo-2`.
        handle.select_session(&sid_child).unwrap();
        let r_child = handle.accept_deferred("child-write").unwrap();
        handle.select_session(&sid_sibling).unwrap();
        let r_sibling = handle.accept_deferred("sibling-free").unwrap();

        // Sibling prefix `monorepo-2` must run concurrently and finish while
        // `monorepo` still holds its write lock, whereas nested child MUST wait
        // with zero attempt inflation.
        wait_receipt_state(
            &handle,
            &r_sibling.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert!(
            server.max_in_flight.load(Ordering::SeqCst) >= 2,
            "sibling prefix must execute in parallel with parent directory"
        );
        assert_eq!(
            handle.receipt_state(&r_child.id),
            Some(ReceiptState::Queued)
        );
        assert_eq!(handle.receipt_by_id(&r_child.id).unwrap().attempts, 0);

        // Release parent -> nested child immediately wakes and completes.
        gate.release("parent-write");
        wait_receipt_state(
            &handle,
            &r_parent.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        gate.release("child-write");
        wait_receipt_state(
            &handle,
            &r_child.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn immediate_follow_up_submit_after_completed_queued_turn_never_fails_agent_busy()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-back2back-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let gate = PromptGate::new();
        let server = ConcurrentSseServer::start(Arc::clone(&gate), Vec::new());
        let handle = AgentHandle::with_config(root.clone(), server.config());
        let sid = handle.create_home_session().unwrap();
        handle.set_autonomous_drain(true);

        // Tightly alternate queued turn -> immediate direct submit as soon as
        // `session_status` flips out of busy (before waiting for receipt
        // settlement), attacking the `_dispatch` vs `workspace_lease` window.
        for round in 0..10_u128 {
            let queued_prompt = format!("queued-round-{round}");
            let receipt = handle.accept_deferred(&queued_prompt).unwrap();
            // Wait until the queued turn actually entered `submit_message_targeted`
            // (projected its User row), NOT merely `queue.take()`, before polling
            // for `!is_busy()`.
            let started = Instant::now() + Duration::from_secs(5);
            while !handle.session_lines(&sid).iter().any(|line| {
                matches!(line, ChatLine::User { text, .. } if text == &queued_prompt)
            }) && Instant::now() < started
            {
                thread::sleep(Duration::from_millis(2));
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            while handle.session_status(&sid).is_busy()
                && Instant::now() < deadline
            {
                thread::sleep(Duration::from_millis(2));
            }
            assert!(
                !handle.session_status(&sid).is_busy(),
                "round {round} stayed busy"
            );
            handle
                .submit_chat(900 + round, &format!("direct-followup-{round}"))
                .unwrap_or_else(|err| {
                    panic!(
                        "round {round} back-to-back submit must never fail with spurious busy: {err}"
                    )
                });
            let deadline2 = Instant::now() + Duration::from_secs(5);
            while handle.session_status(&sid).is_busy()
                && Instant::now() < deadline2
            {
                thread::sleep(Duration::from_millis(2));
            }
            wait_receipt_state(
                &handle,
                &receipt.id,
                ReceiptState::Completed,
                Duration::from_secs(5),
            );
        }

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn max_concurrent_works_counts_foreground_direct_turns_against_background_queue()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-cap-fg-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        let gate = PromptGate::new();
        let server =
            ConcurrentSseServer::start(Arc::clone(&gate), vec!["fg-a", "fg-c"]);
        let handle = AgentHandle::with_config(root.clone(), server.config());
        handle.set_max_concurrent_works_for_test(1);

        let sid_a = create_project_session(&handle, "p-a", root.join("proj-a"));
        let sid_b = create_project_session(&handle, "p-b", root.join("proj-b"));
        let sid_c = create_project_session(&handle, "p-c", root.join("proj-c"));

        // Occupy the single concurrency slot with a foreground direct turn in proj-a.
        handle.select_session(&sid_a).unwrap();
        handle.submit_chat(801, "fg-a").unwrap();
        gate.wait_for_arrivals(1, Duration::from_secs(5));

        // Background queued receipt in independent proj-b must yield to the
        // `max_concurrent_works = 1` cap while `fg-a` runs.
        handle.select_session(&sid_b).unwrap();
        let r_bg = handle.accept_deferred("bg-b").unwrap();
        handle.set_autonomous_drain(true);
        thread::sleep(Duration::from_millis(120));
        assert_eq!(
            handle.receipt_state(&r_bg.id),
            Some(ReceiptState::Queued),
            "background queue must respect total in-flight work cap including foreground turns"
        );
        assert_eq!(handle.receipt_by_id(&r_bg.id).unwrap().attempts, 0);

        // Foreground direct submit in independent proj-c must STILL succeed
        // (foreground user / Router turns are never starved by background slot caps).
        handle.select_session(&sid_c).unwrap();
        handle.submit_chat(802, "fg-c").unwrap();
        gate.wait_for_arrivals(2, Duration::from_secs(5));
        assert_eq!(handle.receipt_state(&r_bg.id), Some(ReceiptState::Queued));

        // Release both foreground turns -> background receipt wakes automatically.
        gate.release_all();
        wait_receipt_state(
            &handle,
            &r_bg.id,
            ReceiptState::Completed,
            Duration::from_secs(5),
        );
        assert_eq!(handle.active_claim_count(), 0);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_blocks_busy_s4_session_search_redacts_secrets_and_manual_rename_keeps_symbols()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-s4-archive-search-{}", next_stamp()));
        std::fs::create_dir_all(&root).unwrap();
        const SECRET_PROMPT: &str = "secret-turn check Bearer tok_supersecret999 and api_key=sk-live1234567890";
        let gate = PromptGate::new();
        let server =
            ConcurrentSseServer::start(Arc::clone(&gate), vec![SECRET_PROMPT]);
        let handle = AgentHandle::with_config(root.clone(), server.config());

        let sid =
            create_project_session(&handle, "p-sec", root.join("proj-sec"));
        handle.select_session(&sid).unwrap();
        handle.submit_chat(901, SECRET_PROMPT).unwrap();
        gate.wait_for_arrivals(1, Duration::from_secs(5));

        // S4 concurrency guard: cannot archive a running session holding a turn/lease.
        assert_eq!(
            handle.set_session_archived(&sid, true),
            Err("notice.agent_busy")
        );

        gate.release_all();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while handle.session_status(&sid).is_busy() {
            assert!(
                std::time::Instant::now() < deadline,
                "session did not settle in time"
            );
            thread::sleep(Duration::from_millis(15));
        }

        // Quick Search must redact secrets before matching and in empty previews.
        assert!(
            handle.search_sessions("sk-live1234567890", 5).is_empty(),
            "plaintext API key must never be probeable via search"
        );
        assert!(
            handle.search_sessions("tok_supersecret999", 5).is_empty(),
            "plaintext Bearer token must never be probeable via search"
        );
        let recent = handle.search_sessions("", 5);
        let snippet = recent
            .iter()
            .find(|h| h.session_id == sid)
            .and_then(|h| h.snippet.as_deref())
            .unwrap_or("");
        assert!(!snippet.contains("sk-live1234567890"), "{snippet}");
        assert!(!snippet.contains("tok_supersecret999"), "{snippet}");

        // Manual rename preserves literal Markdown/punctuation tokens.
        handle.rename_session(&sid, "foo__bar #1 [Q3](v2)").unwrap();
        let summary = handle
            .list_sessions()
            .into_iter()
            .find(|s| s.id == sid)
            .unwrap();
        assert_eq!(summary.title, "foo__bar #1 [Q3](v2)");

        // Archiving an active idle session clears active_session_id.
        assert_eq!(handle.active_session_id().as_deref(), Some(sid.as_str()));
        handle.set_session_archived(&sid, true).unwrap();
        assert_eq!(handle.active_session_id(), None);

        drop(handle);
        drop(server);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn ux07_unified_attention_dismiss_persistence_host_guards_and_zero_counter_deltas()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-ux07-attn-{}", next_stamp()));
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::write(
            root.join("sessions").join("history.json"),
            serde_json::json!({
                "active": "r-mix",
                "sessions": [
                    {
                        "id": "r-mix",
                        "title": "混合待处理会话",
                        "titled": true,
                        "updated_at": 300,
                        "role": "router",
                        "status": {"kind": "idle"},
                        "messages": [{
                            "id": "u-mix-1",
                            "role": "user",
                            "content": [{"type": "text", "text": "帮我搜集并生成简报"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "w-nv",
                        "title": "搜集今日新闻要闻",
                        "titled": true,
                        "updated_at": 310,
                        "role": "worker",
                        "root_session_id": "r-mix",
                        "status": {"kind": "idle"},
                        "submission_outcomes": {
                            "sub-nv": {"kind": "partial", "missing": ["新闻来源校验", "发布时间"]}
                        },
                        "messages": [{
                            "id": "sub-nv",
                            "role": "user",
                            "content": [{"type": "text", "text": "抓取今日新闻"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "w-det",
                        "title": "鉴权失败分支",
                        "titled": true,
                        "updated_at": 305,
                        "role": "worker",
                        "root_session_id": "r-mix",
                        "status": {"kind": "error", "message": "401 unauthorized api key invalid"},
                        "submission_outcomes": {
                            "sub-det": {"kind": "failed", "message": "401 unauthorized api key invalid"}
                        },
                        "messages": [{
                            "id": "sub-det",
                            "role": "user",
                            "content": [{"type": "text", "text": "读取受限源"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "w-ret",
                        "title": "瞬时网关失败分支",
                        "titled": true,
                        "updated_at": 302,
                        "role": "worker",
                        "root_session_id": "r-mix",
                        "status": {"kind": "error", "message": "upstream 502 bad gateway"},
                        "submission_outcomes": {
                            "sub-ret": {"kind": "failed", "message": "upstream 502 bad gateway"}
                        },
                        "messages": [{
                            "id": "sub-ret",
                            "role": "user",
                            "content": [{"type": "text", "text": "拉取行情"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "r-legacy",
                        "title": "旧版无卡等待会话",
                        "titled": true,
                        "updated_at": 200,
                        "role": "router",
                        "status": {"kind": "waiting_for_user"},
                        "messages": [{
                            "id": "u-legacy",
                            "role": "user",
                            "content": [{"type": "text", "text": "旧版等待中任务"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "r-card",
                        "title": "有效卡会话",
                        "titled": true,
                        "updated_at": 150,
                        "role": "router",
                        "status": {"kind": "idle"},
                        "messages": [{
                            "id": "u-card",
                            "role": "user",
                            "content": [{"type": "text", "text": "选定简报文件"}],
                            "source": {"kind": "user"}
                        }]
                    },
                    {
                        "id": "w-card",
                        "title": "文件消歧",
                        "titled": true,
                        "updated_at": 155,
                        "role": "worker",
                        "root_session_id": "r-card",
                        "status": {"kind": "waiting_for_user"},
                        "pending_cards": [{
                            "kind": "disambiguation",
                            "card_id": "card-keep",
                            "created_at_ms": 155,
                            "prompt": "请选择要导出的文件",
                            "impact_boundary": "只影响当前简报",
                            "allow_multi": false,
                            "options": [{
                                "object_id": "opt-1",
                                "label": "简报-A.md",
                                "kind": "file",
                                "extension": "md",
                                "anchor_summary": "reports/简报-A.md"
                            }]
                        }],
                        "messages": [{
                            "id": "sub-card",
                            "role": "user",
                            "content": [{"type": "text", "text": "导出简报"}],
                            "source": {"kind": "user"}
                        }]
                    }
                ]
            })
            .to_string(),
        )
        .unwrap();

        let queue = AcceptanceQueue::new(root.clone());
        let now = 1_760_000_000_000_u64;
        let nv_rcpt = queue
            .accept_strict("w-nv", "抓取今日新闻", Some("req-nv-1"), now)
            .unwrap();
        queue
            .take(&nv_rcpt.id, "att-nv-1", now, 60_000)
            .unwrap()
            .unwrap();
        queue
            .bury_needs_verification(&nv_rcpt.id, "写入中断，结果未知", now + 1)
            .unwrap();

        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let items = handle.session_attention_items("r-mix");
        let nv = items
            .iter()
            .find(|i| i.kind == super::AttentionKind::NeedsVerification)
            .expect("needs_verification item");
        assert!(!nv.capabilities.can_revise);
        assert!(!nv.capabilities.can_retry_receipt);
        assert!(!nv.capabilities.can_retry_delivery);
        assert!(nv.capabilities.can_inspect_reason);
        assert!(nv.capabilities.can_dismiss);
        assert_eq!(
            nv.capabilities.retry_blocked_reason,
            Some("notice.retry_needs_verification")
        );

        let det = items
            .iter()
            .find(|i| i.owner_session_id == "w-det")
            .expect("deterministic failed item");
        assert_eq!(det.severity, super::AttentionSeverity::Error);
        assert!(!det.capabilities.can_revise);
        assert_eq!(
            det.capabilities.retry_blocked_reason,
            Some("notice.retry_deterministic_blocked")
        );

        let ret = items
            .iter()
            .find(|i| i.owner_session_id == "w-ret")
            .expect("transient failed item");
        assert_eq!(ret.severity, super::AttentionSeverity::Error);
        assert!(ret.capabilities.can_revise);
        assert_eq!(ret.capabilities.retry_blocked_reason, None);

        let legacy = handle.session_attention_items("r-legacy");
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].kind, super::AttentionKind::LegacyCardlessWaiting);
        assert!(!legacy[0].capabilities.can_revise);
        assert!(legacy[0].capabilities.can_inspect_reason);
        assert!(legacy[0].capabilities.can_dismiss);

        let card_items = handle.session_attention_items("r-card");
        assert_eq!(card_items.len(), 1);
        assert!(!card_items[0].capabilities.can_dismiss);

        // Counter baseline before host actions / dismiss.
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let msg_count_before = engine.session("w-nv").unwrap().messages.len();
        let deliv_count_before =
            engine.session("w-nv").unwrap().delivery_commits.len();
        let rev_count_before =
            engine.session("w-nv").unwrap().submission_revisions.len();
        let queue_snapshot_before: Vec<(String, u32, bool, bool)> = queue
            .all()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.attempts, r.dead, r.cancelled))
            .collect();

        // Host must block revise_work override on NeedsVerification.
        assert_eq!(
            handle.revise_work("r-mix", "w-nv", "尝试绕过核实", "req-nv-rev"),
            Err("notice.retry_needs_verification")
        );

        // Host must refuse dismissing an active PendingCard.
        assert_eq!(
            handle.apply_card_action(super::CardAction::DismissAttention {
                session_id: "w-card".into(),
                event_key: card_items[0].event_key.clone(),
            }),
            Err("notice.card_pending")
        );
        assert_eq!(handle.session_attention_items("r-card").len(), 1);

        // Dismiss ONLY NeedsVerification on w-nv -> zero counter increments, siblings preserved.
        let nv_key = nv.event_key.clone();
        assert_eq!(
            handle.apply_card_action(super::CardAction::DismissAttention {
                session_id: "w-nv".into(),
                event_key: nv_key.clone(),
            }),
            Ok(super::CardActionOutcome::AttentionDismissed {
                event_key: nv_key.clone(),
                changed: true,
            })
        );
        let rec_after = engine.session("w-nv").unwrap();
        assert_eq!(rec_after.messages.len(), msg_count_before);
        assert_eq!(rec_after.delivery_commits.len(), deliv_count_before);
        assert_eq!(rec_after.submission_revisions.len(), rev_count_before);
        let queue_snapshot_after: Vec<(String, u32, bool, bool)> = queue
            .all()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.attempts, r.dead, r.cancelled))
            .collect();
        assert_eq!(queue_snapshot_after, queue_snapshot_before);
        drop(handle);

        // Cold restart: dismissed alert stays quiet, siblings & legacy & active card intact.
        let reopened = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let active_after_restart = reopened.session_attention_items("r-mix");
        assert!(
            active_after_restart.iter().all(|i| i.event_key != nv_key),
            "dismissed event must remain dismissed after restart"
        );
        assert!(
            active_after_restart
                .iter()
                .any(|i| i.owner_session_id == "w-det")
        );
        assert!(
            active_after_restart
                .iter()
                .any(|i| i.owner_session_id == "w-ret")
        );
        assert!(
            reopened
                .session_all_attention_items("r-mix")
                .iter()
                .any(|(i, dismissed)| i.event_key == nv_key && *dismissed)
        );
        assert!(
            reopened.dismissed_receipt_ids().contains(&nv_rcpt.id),
            "dismissed dead receipt id must persist across restart for queue/board filtering"
        );
        assert_eq!(reopened.session_attention_items("r-legacy").len(), 1);
        assert_eq!(reopened.session_attention_items("r-card").len(), 1);

        // A brand-new failure/receipt event on w-nv re-lights the dot immediately.
        let nv_rcpt_2 = queue
            .accept_strict("w-nv", "再次抓取", Some("req-nv-2"), now + 10)
            .unwrap();
        queue
            .take(&nv_rcpt_2.id, "att-nv-2", now + 10, 60_000)
            .unwrap()
            .unwrap();
        queue
            .bury_needs_verification(&nv_rcpt_2.id, "第二次写入中断", now + 11)
            .unwrap();
        let relit = reopened.session_attention_items("r-mix");
        assert!(
            relit.iter().any(|i| {
                i.owner_session_id == "w-nv"
                    && i.kind == super::AttentionKind::NeedsVerification
                    && i.event_key != nv_key
            }),
            "new failure/version must generate a fresh key and re-highlight"
        );
        assert!(
            !reopened.dismissed_receipt_ids().contains(&nv_rcpt_2.id),
            "fresh receipt must not be treated as dismissed"
        );

        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn router_same_prompt_pending_cards_disambiguate_by_target_hint() {
        let root = std::env::temp_dir().join(format!(
            "flowy-agent-dual-card-titles-{}-{}",
            std::process::id(),
            super::now_ms(),
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("sessions")).unwrap();
        std::fs::write(
            root.join("sessions").join("history.json"),
            serde_json::json!({
                "active": "r-same-prompt",
                "sessions": [{
                    "id": "r-same-prompt",
                    "title": "同一会话两张同文案确认卡",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [
                        {
                            "kind": "disambiguation",
                            "card_id": "c-rep",
                            "created_at_ms": 100,
                            "prompt": "存在多份同名文件，请选择要修改哪一份",
                            "impact_boundary": "仅修改所选 1 个文件",
                            "allow_multi": false,
                            "options": [
                                {"object_id": "f1", "label": "A/report.md", "extension": "md", "anchor_summary": "A/report.md"},
                                {"object_id": "f2", "label": "B/report.md", "extension": "md", "anchor_summary": "B/report.md"}
                            ]
                        },
                        {
                            "kind": "disambiguation",
                            "card_id": "c-sum",
                            "created_at_ms": 200,
                            "prompt": "存在多份同名文件，请选择要修改哪一份",
                            "impact_boundary": "仅修改所选 1 个文件",
                            "allow_multi": false,
                            "options": [
                                {"object_id": "f3", "label": "A/summary.md", "extension": "md", "anchor_summary": "A/summary.md"},
                                {"object_id": "f4", "label": "B/summary.md", "extension": "md", "anchor_summary": "B/summary.md"}
                            ]
                        }
                    ],
                    "messages": []
                }]
            })
            .to_string(),
        )
        .unwrap();

        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let items = handle.session_attention_items("r-same-prompt");
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].title, items[1].title);
        assert!(
            items.iter().any(|i| i.card_id.as_deref() == Some("c-rep")
                && i.title.contains("report.md")),
            "expected report.md disambiguation hint in {items:?}"
        );
        assert!(
            items.iter().any(|i| i.card_id.as_deref() == Some("c-sum")
                && i.title.contains("summary.md")),
            "expected summary.md disambiguation hint in {items:?}"
        );
        drop(handle);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod session_workspace_tests {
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

        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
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

        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.session_status(&sid).is_busy() && Instant::now() < deadline
        {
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
        assert!(index_path.is_file(), "index.json must exist before removal");
        std::fs::remove_file(&index_path).unwrap();

        let reopened =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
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
            folder.is_dir(),
            "deleting a session bound to a local folder must keep the user folder intact"
        );

        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_workspace_deferred_draft_without_project_id_preserves_bound_folder_after_restart()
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

        let online =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let run = online
            .run_accepted_once()
            .expect("drain deferred draft")
            .expect("expected accepted run");
        assert_eq!(run.receipt_id, receipt.id);
        let deadline = Instant::now() + Duration::from_secs(10);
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
        assert_eq!(summary.project_id, None);
        assert_eq!(summary.workspace_root, Some(clean_folder.clone()));
        assert_eq!(
            online.session_bound_workspace(&run.session_id),
            Some(clean_folder)
        );

        drop(online);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn session_workspace_search_matches_folder_name_without_leaking_home_sandbox()
     {
        let root = std::env::temp_dir()
            .join(format!("flowy-session-ws-search-{}", next_stamp()));
        let folder = root.join("apollo-billing-service");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = std::fs::canonicalize(&folder).unwrap();
        let clean_folder = crate::strip_verbatim_prefix(&folder);

        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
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

        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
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
            .expect(
                "bound-folder session should allow explicit override delivery",
            );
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

        let handle =
            AgentHandle::with_config(root.clone(), LlmConfig::default());
        let bound_id = handle
            .create_router_project_session(AgentWorkspace::for_root(folder))
            .expect("create folder-bound router session");
        handle
            .rename_session(&bound_id, "Quarterly review")
            .expect("rename bound session");

        for query in [r"repos\acme-ledger", "repos/acme-ledger", "acme-ledger"]
        {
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
        assert_eq!(
            empty.tracking,
            flowy_agent_core::SessionTurnTracking::Empty
        );

        {
            let engine =
                lock(&handle.inner.engine).clone().expect("engine ready");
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
            let engine =
                lock(&handle.inner.engine).clone().expect("engine ready");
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
                            arguments: r#"{"path":"pricing.md","limit":50}"#
                                .into(),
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
                            content: vec![ContentBlock::text(
                                "# Pricing\nRow 1",
                            )],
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
                                arguments:
                                    r#"{"url":"https://docs.example.com"}"#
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
            InvocationTelemetryStatus, SessionRecord, SessionRole,
            WorkAccessMode,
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
}
