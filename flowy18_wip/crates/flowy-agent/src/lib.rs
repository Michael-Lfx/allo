//! Agent host port. UI depends on this crate only — never on an agent kernel.
//!
//! Turns run through `flowy-agent-core` (pi loop + provider transport) with
//! config from env (`FLOWY_LLM_API_KEY` / `FLOWY_LLM_BASE_URL` /
//! `FLOWY_LLM_MODEL`), Flex BYOK prefs, or local echo when no key is set.
//! Loop events are projected into chat lines for Studio.

mod artifact_source;
mod artifact_store;
mod automation_tools;
mod catalog;
mod config;
mod conversation_artifacts;
pub mod delivery;
mod flex;
mod handle;
mod index;
mod local_path;
mod model;
mod model_directory;
mod office_read;
mod pptx;
mod projection;
mod publish_tool;
mod semantic_verify;
mod session_attachments;
mod title;
mod verify;
pub mod web_tools;

pub use artifact_store::{
    ArtifactManifest, ArtifactPreference, ArtifactRecord, ArtifactStore,
    ArtifactUsage, MAX_ARTIFACT_BYTES, MAX_DELIVERY_BYTES, MAX_DELIVERY_FILES,
    MAX_STORE_BYTES, MAX_STORED_ITEMS, PrepareArtifact, PublicationState,
    ViewCopy, can_open_with_default_app,
};
pub use catalog::{CatalogModel, ProviderCatalog};
pub use config::LlmConfig;
pub use flex::FlexProvider;
pub use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, AttachmentReference,
    AutomationResultMetadata, AutomationRunOutcome, BranchHeartbeat,
    CURRENT_HISTORY_SCHEMA_VERSION, ContextReference, DeliveryCommit,
    DisambiguationOption, DispatchOrigin, EffectOutcome, EffectVerification,
    ExternalEffectVerifier, FactEntry, FactStatus, FailureClass,
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, Lease, MAX_SESSION_TELEMETRY_RECORDS,
    MAX_SKILL_INVOCATIONS, MessageSource, ObjectVerifyState, PendingCard,
    PendingExternalEffect, PendingRouterFollowup, PreToolDecision, PromptQuote,
    PromptQuoteRole, PromptSubmission, QuestionResultRecord, ReceiptState,
    RequiredDeliverable, RetryBlockNote, RetrySafetyDecision,
    ScopedFileEditLock, SessionOrigin, SessionRole, SessionTurnTracking,
    SessionTurnUsageIndex, SessionWorkspace, SkillInvocationRef,
    StopHandoffManifest, SubmissionAttribution, SubmissionOutcome,
    TOOL_SEARCH_NAME, ToolCallArgs, ToolDefinition, ToolExecutionResult,
    ToolExposure, ToolPolicyContext, ToolProvider, ToolProviderContext,
    ToolRegistry, ToolRunContext, ToolSource, TrackedObject, TrackedObjectKind,
    VisionDowngradeReason, WorkAccessMode, WorkContract,
    WorkspaceTargetCandidate, is_trusted_flowy_origin,
    normalize_vision_image_mime,
    tools::{
        SHELL_CONFIRM_REQUIRED, SandboxAvailability, SandboxBackend,
        SandboxPolicy, ShellPolicyDecision, detect_sandbox_availability,
        evaluate_shell_command, has_reserved_device_component,
        is_windows_reparse_point,
    },
};
pub use flowy_skills::{InstallOrigin, InstalledSkill};
pub use handle::{
    AcceptedRun, AgentHandle, AgentUpdate, AgentWorkspace,
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    AttentionTargetResolution, BoardSessionInput, BoardSnapshotInputs,
    CancelOutcome, CardAction, CardActionOutcome, CardSelection,
    ChildWorkState, ChildWorkSummary, DispatchWorkResult, ReportedContextUsage,
    RoutedPendingCard, SessionInvocationRecord, SessionSearchHit,
    SessionSummary, SettledSessionResult, StopTarget, StopWorkResult,
    TaskTarget, WorkStatus, pending_card_summary_title,
    sanitize_user_facing_text,
};
pub use index::{CURRENT_INDEX_SCHEMA_VERSION, validate_session_index};
pub use local_path::{
    LocalReparseKind, classify_local_reparse, has_unc_or_device_prefix,
    is_link_or_unsafe_reparse, resolve_safe_local_dir, resolve_safe_local_file,
    resolve_safe_parent_dir, strip_verbatim_prefix, strip_verbatim_prefix_str,
};
pub use model::{Model, Plan};
pub use model_directory::{
    CLOUD_TIERS, TierResolution, TierSpec, is_locked, required_level,
    resolve_tier, supports_vision,
};
pub use office_read::{
    MAX_OFFICE_PREVIEW_BYTES, OfficePreviewDocument, OfficePreviewError,
    OfficeSheetTable, parse_office_preview_bytes,
};
pub use projection::{
    ChatHistory, ChatLine, ChatLineRole, FileChangeKind, FileEntry,
    QuestionTurnPhase, QuestionTurnStatus, TurnStatus, VerificationIssue,
};
pub use session_attachments::is_under_managed_attachment_dir;
pub use title::{
    TITLE_MAX_CHARS, clamp_title, fallback_title, strip_markdown_inline,
};
pub use verify::{
    PROVENANCE_INVALID, ResolveOutcome, resolve_contract_sync,
    ui_key as verify_ui_key,
};

#[cfg(test)]
extern crate self as flowy_agent;

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod artifact_integration_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_root(tag: &str) -> std::path::PathBuf {
        static NEXT: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let seq = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let temp_dir = std::env::temp_dir();
        let _ = std::fs::create_dir_all(&temp_dir);
        let path = temp_dir.join(format!(
            "flowy-agent-{tag}-{}-{stamp}-{seq}",
            std::process::id()
        ));
        std::fs::create_dir(&path).expect("unique temp root");
        path
    }

    fn mock_handle(root: &std::path::Path) -> AgentHandle {
        AgentHandle::with_config(
            root.to_path_buf(),
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..LlmConfig::default()
            },
        )
    }

    fn wait_for_turn(handle: &AgentHandle) {
        for _ in 0..200 {
            if !handle.turn_status().is_busy() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("turn did not finish");
    }

    #[test]
    fn project_workspace_follows_sessions_and_restores_after_restart() {
        let root = ScratchRoot::new("project-workspaces");
        let project_a = AgentWorkspace {
            project_id: "project-a".into(),
            root: root.0.join("projects/a"),
        };
        let project_b = AgentWorkspace {
            project_id: "project-b".into(),
            root: root.0.join("projects/b"),
        };
        std::fs::create_dir_all(&project_a.root).unwrap();
        std::fs::create_dir_all(&project_b.root).unwrap();
        let expected_a = AgentWorkspace {
            project_id: "project-a".into(),
            root: resolve_safe_local_dir(&project_a.root).unwrap(),
        };
        let expected_b = AgentWorkspace {
            project_id: "project-b".into(),
            root: resolve_safe_local_dir(&project_b.root).unwrap(),
        };

        let handle = mock_handle(&root.0);
        handle.set_workspace_for_new_sessions(Some(project_a));
        let session_a = handle.create_session().unwrap();
        handle.clear_active().unwrap();
        handle.set_workspace_for_new_sessions(Some(project_b));
        let session_b = handle.create_session().unwrap();

        assert!(handle.list_sessions().iter().any(|session| {
            session.id == session_a
                && session.project_id.as_deref() == Some("project-a")
        }));

        handle.select_session(&session_a).unwrap();
        assert_eq!(handle.active_workspace(), Some(expected_a.clone()));
        handle.select_session(&session_b).unwrap();
        assert_eq!(handle.active_workspace(), Some(expected_b.clone()));
        let index = crate::index::SessionIndex::load(&root.0).unwrap();
        assert_eq!(
            index
                .sessions
                .iter()
                .find(|session| session.id == session_a)
                .unwrap()
                .workspace,
            Some(expected_a.clone()),
        );
        assert_eq!(
            index
                .sessions
                .iter()
                .find(|session| session.id == session_b)
                .unwrap()
                .workspace,
            Some(expected_b.clone()),
        );
        drop(handle);

        let reopened = mock_handle(&root.0);
        assert_eq!(reopened.active_workspace(), Some(expected_b));
        reopened.select_session(&session_a).unwrap();
        assert_eq!(reopened.active_workspace(), Some(expected_a));
    }

    struct ScratchRoot(std::path::PathBuf);

    impl ScratchRoot {
        fn new(tag: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicU64 =
                std::sync::atomic::AtomicU64::new(0);
            loop {
                let id =
                    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let root = std::env::temp_dir().join(format!(
                    "flowy-agent-test-{}-{tag}-{id}",
                    std::process::id()
                ));
                match std::fs::create_dir(&root) {
                    Ok(()) => return Self(root),
                    Err(error)
                        if error.kind()
                            == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => {
                        panic!("could not create test directory: {error}")
                    }
                }
            }
        }
    }

    impl Drop for ScratchRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn send_echoes_through_mock_when_no_key() {
        let root = temp_root("echo");
        let handle = AgentHandle::new(root);
        handle.create_session().unwrap();
        handle.send("hello harness").unwrap();
        // Wait for idle completion.
        for _ in 0..50 {
            if matches!(handle.turn_status(), TurnStatus::Completed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let lines = handle.lines();
        assert!(
            lines.iter().any(|line| matches!(line, ChatLine::User { text, .. } if text == "hello harness")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|line| {
                matches!(line, ChatLine::Assistant { text, .. } if text == "hello harness")
            }),
            "{lines:?}"
        );
    }

    #[test]
    fn empty_prompt_is_rejected() {
        let handle = AgentHandle::new(temp_root("empty"));
        assert_eq!(handle.send("  "), Err("notice.prompt_empty"));
    }

    #[test]
    fn official_skills_are_loaded_into_the_agent_catalog() {
        let handle = mock_handle(&temp_root("official-skills"));
        let catalog = handle.skill_catalog();
        assert!(catalog.iter().any(|skill| {
            skill.id.owner_handle == "flowy"
                && skill.id.slug == "excel"
                && skill.auto_invoke
        }));
        assert!(catalog.iter().any(|skill| {
            skill.id.owner_handle == "flowy" && skill.id.slug == "pdf"
        }));
        assert!(catalog.iter().any(|skill| {
            skill.id.owner_handle == "flowy"
                && skill.id.slug == "find-skills"
                && skill.auto_invoke
        }));
    }

    #[test]
    fn failed_source_deletion_restores_full_core_history() {
        let root = ScratchRoot::new("delete-source-index-failure");
        let handle = mock_handle(&root.0);
        let id = handle.create_home_session().unwrap();
        handle.send("keep the full history").unwrap();
        for _ in 0..100 {
            if !handle.has_busy_session() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!handle.has_busy_session());
        let before = flowy_agent_core::SessionIndex::load(&root.0)
            .unwrap()
            .get(&id)
            .unwrap()
            .clone();
        let index_path = crate::index::SessionIndex::path(&root.0);
        std::fs::remove_file(&index_path).unwrap();
        std::fs::create_dir(&index_path).unwrap();
        assert_eq!(
            handle.delete_session(&id),
            Err("notice.session_storage_failed")
        );
        let restored = flowy_agent_core::SessionIndex::load(&root.0).unwrap();
        assert_eq!(restored.get(&id), Some(&before));
        assert!(!handle.source_deleted(&id));
        assert!(
            handle
                .list_sessions()
                .iter()
                .any(|session| session.id == id)
        );
    }

    #[test]
    fn new_home_origin_and_workspace_survive_ui_index_rebuild() {
        let root = ScratchRoot::new("home-source-rebuild");
        let handle = mock_handle(&root.0);
        let id = handle.create_home_session().unwrap();
        let original = flowy_agent_core::SessionIndex::load(&root.0)
            .unwrap()
            .get(&id)
            .unwrap()
            .clone();
        assert_eq!(original.origin, SessionOrigin::Home);
        assert!(original.workspace.as_ref().unwrap().root.ends_with(&id));
        drop(handle);
        std::fs::write(crate::index::SessionIndex::path(&root.0), b"{broken")
            .unwrap();
        let restored = mock_handle(&root.0);
        let history = flowy_agent_core::SessionIndex::load(&root.0).unwrap();
        assert_eq!(history.get(&id).unwrap().origin, SessionOrigin::Home);
        assert_eq!(history.get(&id).unwrap().workspace, original.workspace);
        assert!(restored.source_available(&id));
    }

    #[test]
    fn title_fallback_used_without_live_key() {
        let root = temp_root("title");
        let handle = mock_handle(&root);
        handle.create_session().unwrap();
        handle.send("build a slide deck about cats").unwrap();
        for _ in 0..50 {
            if !handle.session_title().is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let title = handle.session_title();
        assert!(
            title.contains("build")
                || title.contains("slide")
                || title.contains("cats"),
            "title={title}"
        );
        let history = flowy_agent_core::SessionIndex::load(&root).unwrap();
        let active = handle.active_session_id().expect("active session");
        let record = history
            .sessions
            .iter()
            .find(|record| record.id == active)
            .expect("session history");
        assert_eq!(record.title, title);
        assert!(record.titled);
    }

    #[test]
    fn restoring_history_does_not_project_replayed_events_twice() {
        let root = ScratchRoot::new("restore-duplicates");
        let lines: Vec<_> = (0..1000)
            .map(|i| {
                if i % 2 == 0 {
                    ChatLine::User {
                        text: format!("user {i}"),
                        message_id: None,
                        submission: None,
                    }
                } else {
                    ChatLine::Assistant {
                        text: format!("assistant {i}"),
                        message_id: None,
                    }
                }
            })
            .collect();
        crate::index::SessionIndex {
            active: Some("restored-session".into()),
            sessions: vec![crate::index::SessionRecord {
                id: "restored-session".into(),
                title: "Existing".into(),
                updated_at: 1,
                lines: lines.clone(),
                status: TurnStatus::Completed,
                titled: true,
                workspace: None,
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: false,
                archived: false,
                ..crate::index::SessionRecord::default()
            }],
            ..crate::index::SessionIndex::default()
        }
        .save(&root.0)
        .unwrap();
        let handle = mock_handle(&root.0);
        assert_eq!(handle.lines(), lines);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(handle.lines(), lines);
    }

    #[test]
    fn restoring_rich_history_preserves_rows_without_replaying_them_twice() {
        let root = ScratchRoot::new("restore-rich-history");
        let mut lines = Vec::new();
        for i in 0..200 {
            lines.push(ChatLine::User {
                text: format!("question {i}"),
                message_id: None,
                submission: None,
            });
            lines.push(ChatLine::Reasoning {
                text: format!("reasoning {i}"),
                duration_secs: 2,
                live: false,
            });
            lines.push(ChatLine::ToolCall {
                name: "read_file".into(),
                target: format!("file-{i}"),
                call_id: format!("call-{i}"),
                running: false,
            });
            lines.push(ChatLine::ToolResult {
                text: format!("result {i}"),
                is_error: i % 2 == 0,
            });
            lines.push(ChatLine::Assistant {
                text: format!("answer {i}"),
                message_id: None,
            });
        }
        crate::index::SessionIndex {
            active: Some("rich-session".into()),
            sessions: vec![crate::index::SessionRecord {
                id: "rich-session".into(),
                title: "Rich history".into(),
                updated_at: 1,
                lines: lines.clone(),
                status: TurnStatus::Completed,
                titled: true,
                workspace: None,
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: false,
                archived: false,
                ..crate::index::SessionRecord::default()
            }],
            ..crate::index::SessionIndex::default()
        }
        .save(&root.0)
        .unwrap();

        let handle = mock_handle(&root.0);
        assert_eq!(handle.lines(), lines);
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(handle.lines(), lines);
    }

    #[test]
    fn restoring_completed_turn_repairs_a_stale_index() {
        use flowy_agent_core::{
            SessionIndex as History, SessionRecord, TurnState,
            types::{ContentBlock, Message, MessageSource, Role},
        };

        let root = ScratchRoot::new("restore-completed-turn");
        let id = "restored-session";
        let prompt = ChatLine::User {
            text: "repeated question".into(),
            message_id: None,
            submission: None,
        };
        let earlier = ChatLine::Assistant {
            text: "earlier answer".into(),
            message_id: None,
        };
        let reasoning = ChatLine::Reasoning {
            text: "verified details".into(),
            duration_secs: 3,
            live: false,
        };
        let receipt = ChatLine::TaskReceipt {
            task_id: "inventory-test".into(),
            goal: "saved receipt".into(),
        };
        let mut index = crate::index::SessionIndex {
            active: Some(id.into()),
            sessions: vec![crate::index::SessionRecord {
                id: id.into(),
                title: "Existing".into(),
                updated_at: 1,
                lines: vec![
                    prompt.clone(),
                    earlier,
                    prompt.clone(),
                    reasoning.clone(),
                    receipt.clone(),
                ],
                status: TurnStatus::Running,
                titled: true,
                workspace: None,
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: false,
                archived: false,
                ..crate::index::SessionRecord::default()
            }],
            ..crate::index::SessionIndex::default()
        };
        index.save(&root.0).unwrap();

        let user_message = |id: &str| Message {
            id: id.into(),
            role: Role::User,
            content: vec![ContentBlock::text("repeated question")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        let assistant_message = |id: &str, content| Message {
            id: id.into(),
            role: Role::Assistant,
            content,
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "test".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        History {
            active: None,
            sessions: vec![SessionRecord {
                id: id.into(),
                updated_at: 2,
                status: TurnState::Completed,
                messages: vec![
                    user_message("u-1"),
                    assistant_message(
                        "a-1",
                        vec![ContentBlock::text("earlier answer")],
                    ),
                    user_message("submission-00000000000000000000000000000001"),
                    assistant_message(
                        "a-2",
                        vec![
                            ContentBlock::Reasoning {
                                text: "verified details".into(),
                            },
                            ContentBlock::text("durably saved answer"),
                        ],
                    ),
                ],
                ..SessionRecord::default()
            }],
            ..History::default()
        }
        .save(&root.0)
        .unwrap();

        let expected = [
            ChatLine::User {
                text: "repeated question".into(),
                message_id: Some("u-1".into()),
                submission: None,
            },
            ChatLine::Assistant {
                text: "earlier answer".into(),
                message_id: Some("a-1".into()),
            },
            ChatLine::User {
                text: "repeated question".into(),
                message_id: Some(
                    "submission-00000000000000000000000000000001".into(),
                ),
                submission: None,
            },
            reasoning,
            ChatLine::Assistant {
                text: "durably saved answer".into(),
                message_id: Some("a-2".into()),
            },
            receipt,
        ];
        for _ in 0..2 {
            let handle = mock_handle(&root.0);
            assert_eq!(handle.turn_status(), TurnStatus::Completed);
            assert_eq!(handle.lines(), expected);
        }

        // The same prompt in an additional interrupted turn is a different run.
        index.sessions[0].lines = expected.to_vec();
        index.sessions[0].lines.push(prompt);
        index.sessions[0].updated_at = 2;
        index.save(&root.0).unwrap();
        let handle = mock_handle(&root.0);
        assert_eq!(handle.turn_status(), TurnStatus::Stopped);
        assert_eq!(handle.lines(), index.sessions[0].lines);
    }

    #[test]
    fn interrupted_session_can_be_used_after_restart() {
        let root = ScratchRoot::new("interrupted");
        let index = crate::index::SessionIndex {
            active: Some("interrupted-session".into()),
            sessions: vec![crate::index::SessionRecord {
                id: "interrupted-session".into(),
                title: "Existing task".into(),
                updated_at: 1,
                lines: vec![
                    ChatLine::User {
                        text: "Earlier prompt".into(),
                        message_id: None,
                        submission: None,
                    },
                    ChatLine::Reasoning {
                        text: "thinking".into(),
                        duration_secs: 2,
                        live: true,
                    },
                    ChatLine::ToolCall {
                        name: "read_file".into(),
                        target: "file".into(),
                        call_id: "call-1".into(),
                        running: true,
                    },
                ],
                status: TurnStatus::Running,
                titled: true,
                workspace: None,
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: false,
                archived: false,
                ..crate::index::SessionRecord::default()
            }],
            ..crate::index::SessionIndex::default()
        };
        std::fs::create_dir_all(root.0.join("sessions")).unwrap();
        std::fs::write(
            crate::index::SessionIndex::path(&root.0),
            serde_json::to_vec(&index).unwrap(),
        )
        .unwrap();

        let handle = mock_handle(&root.0);
        assert_eq!(handle.turn_status(), TurnStatus::Stopped);
        let saved = crate::index::SessionIndex::load(&root.0).unwrap();
        assert_eq!(saved.sessions[0].status, TurnStatus::Stopped);
        assert!(saved.sessions[0].lines.iter().any(|line| matches!(
            line,
            ChatLine::Reasoning { live: false, .. }
        )));
        assert!(saved.sessions[0].lines.iter().any(|line| matches!(
            line,
            ChatLine::ToolCall { running: false, .. }
        )));
        assert!(handle.lines().iter().any(|line| matches!(line, ChatLine::User { text, .. } if text == "Earlier prompt")));
        assert!(handle.send("Continue").is_ok());
        for _ in 0..50 {
            if !matches!(handle.turn_status(), TurnStatus::Running) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[test]
    fn corrupt_index_is_quarantined_and_app_still_opens() {
        let root = ScratchRoot::new("corrupt");
        let path = crate::index::SessionIndex::path(&root.0);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{broken").unwrap();

        let handle = mock_handle(&root.0);
        assert!(handle.create_session().is_ok());
        assert!(
            handle
                .drain_updates()
                .iter()
                .any(|update| matches!(update, AgentUpdate::StorageError))
        );
        let backup = std::fs::read_dir(root.0.join("sessions"))
            .unwrap()
            .filter_map(Result::ok)
            .find(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("index.corrupt-")
            })
            .expect("corrupt index backup");
        assert_eq!(std::fs::read(backup.path()).unwrap(), b"{broken");
    }

    #[test]
    fn corrupt_index_is_quarantined_and_history_sessions_are_restored() {
        let root = ScratchRoot::new("corrupt-index-history");
        let history = flowy_agent_core::SessionIndex {
            active: None,
            sessions: vec![flowy_agent_core::SessionRecord {
                id: "history-only".into(),
                title: "From history".into(),
                titled: true,
                updated_at: 1,
                status: flowy_agent_core::TurnState::Completed,
                messages: vec![
                    flowy_agent_core::Message {
                        id: "m1".into(),
                        role: flowy_agent_core::Role::User,
                        content: vec![flowy_agent_core::ContentBlock::text(
                            "hello",
                        )],
                        source: flowy_agent_core::MessageSource::User,
                        display_text: None,
                        dispatch_receipt_id: None,
                        turn_id: None,
                        submission: None,
                    },
                    flowy_agent_core::Message {
                        id: "m2".into(),
                        role: flowy_agent_core::Role::Assistant,
                        content: vec![flowy_agent_core::ContentBlock::text(
                            "hi",
                        )],
                        source: flowy_agent_core::MessageSource::Model {
                            provider: "flowy".into(),
                            model: "m".into(),
                        },
                        display_text: None,
                        dispatch_receipt_id: None,
                        turn_id: None,
                        submission: None,
                    },
                ],
                todos: Vec::new(),
                ..flowy_agent_core::SessionRecord::default()
            }],
            ..flowy_agent_core::SessionIndex::default()
        };
        history.save(&root.0).unwrap();
        std::fs::write(crate::index::SessionIndex::path(&root.0), b"{broken")
            .unwrap();

        let handle = mock_handle(&root.0);
        let sessions = handle.list_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "history-only");
        handle.select_session("history-only").unwrap();
        assert_eq!(
            handle.lines(),
            vec![
                ChatLine::User {
                    text: "hello".into(),
                    message_id: Some("m1".into()),
                    submission: None,
                },
                ChatLine::Assistant {
                    text: "hi".into(),
                    message_id: Some("m2".into()),
                }
            ]
        );
    }

    #[test]
    fn failed_session_storage_rejects_new_sessions_and_submissions() {
        let root = ScratchRoot::new("save-failure");
        let handle = mock_handle(&root.0);
        let active = handle.create_session().unwrap();
        handle.drain_updates();
        std::fs::remove_dir_all(root.0.join("sessions")).unwrap();
        std::fs::write(root.0.join("sessions"), b"not a directory").unwrap();

        assert_eq!(
            handle.create_session(),
            Err("notice.session_storage_failed")
        );
        assert_eq!(
            handle.send("cannot durably submit"),
            Err("notice.session_storage_failed")
        );
        assert_eq!(
            handle.active_session_id().as_deref(),
            Some(active.as_str())
        );
        assert_eq!(handle.list_sessions().len(), 1);
        assert_eq!(handle.lines().as_slice(), []);
        assert!(!handle.turn_status().is_busy());
    }

    #[test]
    fn corrupt_history_is_quarantined_and_projection_still_loads() {
        let root = ScratchRoot::new("corrupt-history");
        let lines = vec![
            ChatLine::User {
                text: "Earlier prompt".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "Earlier answer".into(),
                message_id: None,
            },
        ];
        crate::index::SessionIndex {
            active: Some("history-session".into()),
            sessions: vec![crate::index::SessionRecord {
                id: "history-session".into(),
                title: "Existing".into(),
                updated_at: 1,
                lines: lines.clone(),
                status: TurnStatus::Completed,
                titled: true,
                workspace: None,
                origin: SessionOrigin::default(),
                session_workspace: None,
                pinned: false,
                archived: false,
                ..crate::index::SessionRecord::default()
            }],
            ..crate::index::SessionIndex::default()
        }
        .save(&root.0)
        .unwrap();
        std::fs::write(
            flowy_agent_core::SessionIndex::path(&root.0),
            b"{broken",
        )
        .unwrap();

        let handle = mock_handle(&root.0);
        assert_eq!(handle.lines(), lines);
        assert!(handle.create_session().is_ok());
        assert!(
            std::fs::read_dir(root.0.join("sessions"))
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("history.corrupt-"))
        );
    }

    #[test]
    fn an_accepted_receipt_runs_once_and_completes() {
        let root = temp_root("accepted-run");
        let handle = mock_handle(&root);
        let receipt =
            handle.accept_deferred("run the receipt").expect("accept");
        let run = handle.run_accepted_once().expect("run").expect("claimed");
        assert_eq!(run.receipt_id, receipt.id);
        assert!(handle.has_active_claim());
        assert_eq!(
            handle.active_session_id(),
            None,
            "background queue dispatch must not hijack empty Home active selection"
        );
        for _ in 0..200 {
            if !handle.has_busy_session() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(
            handle.claimed_session_status(),
            Some(TurnStatus::Completed)
        );
        handle.finish_accepted(true).expect("complete");
        assert!(!handle.has_active_claim());
        assert_eq!(handle.pending_acceptances().len(), 0);
        assert!(handle.session_lines(&run.session_id).iter().any(|line| {
            matches!(line, ChatLine::User { text, .. } if text == "run the receipt")
        }));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_released_receipt_is_retried() {
        let root = temp_root("accepted-retry");
        let handle = mock_handle(&root);
        let receipt =
            handle.accept_deferred("retry the receipt").expect("accept");
        let first = handle.run_accepted_once().expect("run").expect("claimed");
        for _ in 0..200 {
            if !handle.has_busy_session() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        handle.finish_accepted(false).expect("release");
        assert_eq!(
            handle.pending_acceptances().len(),
            0,
            "a released receipt waits for its backoff"
        );
        std::thread::sleep(std::time::Duration::from_millis(5_100));
        assert_eq!(handle.pending_acceptances().len(), 1);
        let second = handle
            .run_accepted_once()
            .expect("run again")
            .expect("claimed again");
        assert_eq!(second.receipt_id, receipt.id);
        assert_ne!(second.attempt_id, first.attempt_id);
        for _ in 0..200 {
            if !handle.has_busy_session() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        handle.finish_accepted(true).expect("complete");
        assert_eq!(handle.pending_acceptances().len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_accepted_receipt_reuses_its_session_hint() {
        let root = temp_root("accepted-hint");
        let handle = mock_handle(&root);
        let session = handle.create_home_session().expect("session");
        let receipt = handle.accept_deferred("hinted receipt").expect("accept");
        assert_eq!(receipt.session_hint.as_deref(), Some(session.as_str()));
        let run = handle.run_accepted_once().expect("run").expect("claimed");
        assert_eq!(run.session_id, session);
        wait_for_turn(&handle);
        handle.finish_accepted(true).expect("complete");
        assert_eq!(handle.pending_acceptances().len(), 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn boot_fails_closed_on_future_history_and_rebuilds_unsupported_index_from_v1_history()
     {
        // Case A: Both history.json and index.json require a newer reader (v99).
        // Boot must fail closed and leave BOTH files untouched byte-for-byte.
        let future_root = ScratchRoot::new("boot-future-history");
        let sessions_dir = future_root.0.join("sessions");
        std::fs::create_dir_all(&sessions_dir).unwrap();
        let future_history =
            br#"{"schema_version":99,"min_reader_version":99,"active":"s1","sessions":[]}"#;
        let future_index =
            br#"{"schema_version":99,"min_reader_version":99,"active":"s1","sessions":[]}"#;
        let history_path = flowy_agent_core::SessionIndex::path(&future_root.0);
        let index_path = crate::index::SessionIndex::path(&future_root.0);
        std::fs::write(&history_path, future_history).unwrap();
        std::fs::write(&index_path, future_index).unwrap();

        let handle_future = mock_handle(&future_root.0);
        assert!(handle_future.list_sessions().is_empty());
        assert!(
            handle_future.create_session().is_err(),
            "fail-closed boot must block mutating session creation"
        );
        assert_eq!(std::fs::read(&history_path).unwrap(), future_history);
        assert_eq!(std::fs::read(&index_path).unwrap(), future_index);
        drop(handle_future);

        // Case B: history.json is valid v1, while index.json is v99 (unsupported cache).
        // Boot must back up the v99 index.json before rebuilding the v1 cache from history.json.
        let rebuild_root = ScratchRoot::new("boot-rebuild-v99-index");
        let v1_history = flowy_agent_core::SessionIndex {
            active: Some("v1-session".into()),
            sessions: vec![flowy_agent_core::SessionRecord {
                id: "v1-session".into(),
                title: "Recovered from v1".into(),
                titled: true,
                updated_at: 10,
                status: flowy_agent_core::TurnState::Completed,
                messages: vec![flowy_agent_core::Message {
                    id: "u1".into(),
                    role: flowy_agent_core::Role::User,
                    content: vec![flowy_agent_core::ContentBlock::text(
                        "still here",
                    )],
                    source: flowy_agent_core::MessageSource::User,
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                }],
                ..flowy_agent_core::SessionRecord::default()
            }],
            ..flowy_agent_core::SessionIndex::default()
        };
        v1_history.save(&rebuild_root.0).unwrap();
        std::fs::write(
            crate::index::SessionIndex::path(&rebuild_root.0),
            future_index,
        )
        .unwrap();

        let rebuilt = mock_handle(&rebuild_root.0);
        let sessions = rebuilt.list_sessions();
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "v1-session");
        let reloaded_index =
            crate::index::SessionIndex::load(&rebuild_root.0).unwrap();
        assert_eq!(reloaded_index.schema_version, CURRENT_INDEX_SCHEMA_VERSION);
        assert_eq!(
            reloaded_index.min_reader_version,
            CURRENT_INDEX_SCHEMA_VERSION
        );
        let backups: Vec<std::path::PathBuf> =
            std::fs::read_dir(rebuild_root.0.join("sessions"))
                .unwrap()
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    path.file_name().and_then(|name| name.to_str()).is_some_and(
                        |name| name.starts_with("index.unsupported-"),
                    ) && path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
                })
                .collect();
        assert_eq!(
            backups.len(),
            1,
            "unsupported newer index.json must be backed up before rebuild"
        );
        assert_eq!(
            std::fs::read(&backups[0]).unwrap(),
            future_index,
            "backup must preserve the exact original v99 index.json bytes"
        );
    }
}
