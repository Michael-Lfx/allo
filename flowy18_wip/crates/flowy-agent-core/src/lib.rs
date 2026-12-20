//! Host-owned agent core seams: messages, tool definitions, guarded execution.
//!
//! This crate intentionally has no agent kernel, plugin system, or transport
//! dependency. The loop and HTTP provider are added separately so the tool and
//! session layer can be tested without a running model.

pub mod acceptance;
pub mod engine;
pub mod invocation_telemetry;
pub mod loop_runner;
pub mod multimodal;
#[deny(dead_code)]
pub mod provider_contract;
pub mod retry_policy;
pub mod run_fence;
pub mod safe_file;
pub mod session;
pub mod tools;
pub mod transport;
pub mod types;

pub use acceptance::{
    AcceptanceQueue, AcceptedMessage, DispatchOrigin, DraftTarget, Lease,
    ReceiptState, RetryBlockNote,
};
pub use engine::{
    Engine, EngineConfig, EnqueueOutcome, OutboundContextScope, RunError,
    TurnObserver,
};
pub use invocation_telemetry::{
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, MAX_SESSION_TELEMETRY_RECORDS,
};
pub use loop_runner::{
    CacheReadTelemetry, CoreSkillRef, CycleGuard, CycleGuardThresholds,
    CycleTrip, IncompleteStopReason, LoopOutcome, MESSAGE_OVERHEAD, ModelRoute,
    PreToolDecision, PreToolHook, PromptCacheFence, PromptCacheLayout,
    RetryBoundaryContext, RetryBoundaryController, RetryDecision,
    RetryErrorKind, RetryRedLine, ReviewHook, StructuredRequest,
    ToolEffectClass, ToolOutcomeClass, TurnRequest, TurnResult,
    VisionDowngradeHook, args_only_call_signature, canonical_tool_args_json,
    classify_tool_outcome, complete_structured_with_stream,
    complete_structured_with_telemetry, complete_text_with_telemetry,
    estimate_text_tokens, log_preview, output_reserve_tokens, run_turn,
    stable_truncate_chars,
};
pub use multimodal::{
    MAX_ENCODED_IMAGE_BYTES, MAX_IMAGE_DECODE_ALLOC_BYTES, MAX_IMAGE_DIMENSION,
    MAX_IMAGE_LONG_EDGE, MAX_IMAGE_PIXELS, MAX_IMAGE_RAW_BYTES,
    MAX_IMAGES_PER_TURN, MAX_TOTAL_LIVE_IMAGES, MultimodalError,
    MultimodalWindowBudget, PreparedImage, RECENT_IMAGE_USER_TURNS,
    VisionDowngradeReason, apply_multimodal_window,
    is_vision_unsupported_400_error, normalize_vision_image_mime,
    prepare_image_content,
};
pub use provider_contract::{
    ModelEventStream, ModelProvider, ModelRequest, ModelStreamEvent,
    PinnedModelId, PriorityHint, ProviderError, model_event_stream,
};
pub use retry_policy::{
    EffectOutcome, EffectVerification, ExternalEffectVerifier, FailureClass,
    PendingExternalEffect, RetrySafetyDecision, classify_failure,
    evaluate_retry_safety, has_transient_http_status_lower,
    is_host_orchestration_tool, is_transient_tool_error,
};
pub use rpi_ai::{model::OpenaiThinkingFormat, types::ThinkingLevel};
pub use run_fence::{PublishToken, RunFence, RunTicket};
pub use session::{
    BranchHeartbeat, CURRENT_HISTORY_SCHEMA_VERSION, CorrectionRecord,
    CorrectionStatus, DeliveryCommit, DeliveryCommitter, DeliveryDependency,
    DependencyMode, DisambiguationOption, DispatchRecord, FactEntry,
    FactStatus, GOAL_CONTINUATION_BUDGET, GoalPhase, GoalStep,
    ObjectVerifyState, OpenGoal, PendingCard, PendingCardResolution,
    PendingRouterFollowup, PermissionMode, QuestionResultRecord,
    RequiredDeliverable, ScopeConfirmTargetRecord, ScopedFileEditLock,
    SessionIndex, SessionOrigin, SessionRecord, SessionRole,
    SessionTurnTracking, SessionTurnUsageIndex, SessionWorkspace,
    StopHandoffManifest, SubmissionAttribution, SubmissionOutcome,
    TrackedObject, TrackedObjectKind, TurnScope, TurnState,
    TurnUsageRuntimeContext, WorkAccessMode, WorkContract, WorkDependencySpec,
    WorkerProvenance, WorkspaceTargetCandidate, brief_fingerprint,
    count_flowy_llm_calls_by_turn, is_scratch_deliverable_name,
};
pub use tools::{
    ActivatedToolSet, MAX_ACTIVATED_TOOLS_PER_TURN, SearchableToolEntry,
    TOOL_SEARCH_NAME, ToolDefinition, ToolExposure, ToolPolicyContext,
    ToolProvider, ToolProviderContext, ToolRegistry, ToolSource,
};
pub use transport::{
    IsolatedOneShotError, IsolatedOneShotReply, IsolatedOneShotRequest,
    OpenAiModelProvider, TRUNCATED_TOOL_CALL_ARGS_CODE, echo_stream_fn,
    generate_turn_id, guard_truncated_tool_calls, is_trusted_flowy_origin,
    model_provider_stream_fn, openai_stream_fn, openai_structured_stream_fn,
    prewarm_llm_origin, run_turn_with_provider, send_isolated_oneshot,
};

pub use types::{
    ApprovedShellCall, ArtifactReceipt, AttachmentReference,
    AutomationResultMetadata, AutomationRunOutcome, CancelToken, ContentBlock,
    ContextReference, MAX_SKILL_INVOCATIONS, Message, MessageId, MessageSource,
    PromptQuote, PromptQuoteRole, PromptSubmission, PromptTurn, Role,
    SkillInvocationRef, TodoItem, TodoSink, TodoStatus, ToolCallArgs,
    ToolExecutionResult, ToolRunContext, ToolSchema,
};

#[cfg(test)]
extern crate self as flowy_agent_core;

#[cfg(test)]
mod router_core_tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "flowy-core-router-{tag}-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&root);
            std::fs::create_dir_all(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct NoopObserver;
    impl TurnObserver for NoopObserver {}

    #[test]
    fn legacy_session_and_message_source_roundtrip_compat() {
        let legacy: SessionRecord =
            serde_json::from_str(r#"{"id":"legacy-1","messages":[]}"#).unwrap();
        assert_eq!(legacy.role, SessionRole::Standard);
        assert_eq!(legacy.access_mode, WorkAccessMode::ReadWrite);
        assert_eq!(legacy.pending_router_followups, Vec::new());
        assert_eq!(legacy.dispatch_requests.len(), 0);

        let sources = [
            MessageSource::User,
            MessageSource::CardResume,
            MessageSource::SystemEvent {
                event_kind: "work_event_batch".into(),
            },
            MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-1".into(),
                    run_id: "run-1".into(),
                    title: "Daily Digest".into(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: Some(1_760_000_000_000),
                    duration_secs: Some(12),
                    prompt: "Summarize updates".into(),
                    full_body: Some("Full unclipped output".into()),
                },
            )),
            MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-2".into(),
                    run_id: "run-2".into(),
                    title: "Nightly Check".into(),
                    outcome: AutomationRunOutcome::Interrupted,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: String::new(),
                    full_body: None,
                },
            )),
            MessageSource::Reminder {
                automation_id: "auto-3".into(),
                run_id: "run-3".into(),
                title: "Standup".into(),
            },
        ];
        for src in sources {
            let json = serde_json::to_string(&src).unwrap();
            let parsed: MessageSource = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, src);
        }

        let auto_json = serde_json::to_value(MessageSource::AutomationResult(
            Box::new(AutomationResultMetadata {
                automation_id: "auto-1".into(),
                run_id: "run-1".into(),
                title: "Daily Digest".into(),
                outcome: AutomationRunOutcome::Failed,
                started_at_ms: None,
                duration_secs: None,
                prompt: "Check alerts".into(),
                full_body: None,
            }),
        ))
        .unwrap();
        assert_eq!(auto_json["kind"], "automation-result");
        assert_eq!(auto_json["outcome"], "failed");
        assert!(auto_json.get("started_at_ms").is_none());
        assert!(auto_json.get("duration_secs").is_none());
        assert!(auto_json.get("full_body").is_none());

        let rem_json = serde_json::to_value(MessageSource::Reminder {
            automation_id: "auto-3".into(),
            run_id: "run-3".into(),
            title: "Standup".into(),
        })
        .unwrap();
        assert_eq!(rem_json["kind"], "reminder");
        assert_eq!(rem_json["automation_id"], "auto-3");
        assert_eq!(rem_json["run_id"], "run-3");
        assert_eq!(rem_json["title"], "Standup");

        let sys = PromptTurn::system_event("work_event_batch", "[batch]");
        assert_eq!(sys.display.as_deref(), Some(""));
        assert_eq!(
            sys.source,
            MessageSource::SystemEvent {
                event_kind: "work_event_batch".into()
            }
        );
        let resume = PromptTurn::card_resume("[resumed]", Some(String::new()));
        assert_eq!(resume.source, MessageSource::CardResume);
    }

    #[test]
    fn accept_strict_roundtrips_and_preserves_binding_across_retry_dead() {
        let scratch = Scratch::new("accept-strict");
        let queue = AcceptanceQueue::new(&scratch.0);
        let legacy_receipt = queue.accept(Some("s-1"), "normal", 10).unwrap();
        assert!(!legacy_receipt.strict_target);
        assert!(legacy_receipt.target_session_id.is_none());

        let strict = queue
            .accept_strict("w-1", "heavy task", Some("req-1"), 20)
            .unwrap();
        assert!(strict.strict_target);
        assert_eq!(strict.target_session_id.as_deref(), Some("w-1"));
        assert_eq!(strict.dispatch_request_id.as_deref(), Some("req-1"));

        let replayed = queue.get(&strict.id).unwrap().unwrap();
        assert!(replayed.strict_target);
        assert_eq!(replayed.target_session_id.as_deref(), Some("w-1"));
        assert_eq!(replayed.dispatch_request_id.as_deref(), Some("req-1"));

        // Exhaust and retry_dead -> strict_target and dispatch_request_id stay pinned.
        let taken = queue.take(&strict.id, "att-1", 25, 5000).unwrap().unwrap();
        assert!(taken.strict_target);
        assert!(queue.give_up(&strict.id, "att-1", 30).unwrap());
        let requeued = queue.retry_dead(&strict.id, 35).unwrap().unwrap();
        assert!(requeued.strict_target);
        assert_eq!(requeued.target_session_id.as_deref(), Some("w-1"));
        assert_eq!(requeued.dispatch_request_id.as_deref(), Some("req-1"));
    }

    #[test]
    fn engine_router_followups_dispatch_ledger_and_atomic_pop_work() {
        let scratch = Scratch::new("engine-router");
        let config = EngineConfig {
            route: ModelRoute::default(),
            api_key: None,
            system: String::new(),
            registry: tools::ToolRegistry::new(),
            cwd: None,
            todos: None,
            delivery_committer: None,
            work_contract: None,
            pre_tool_hook: None,
            pre_activated_tools: Vec::new(),
            committed_wal_seq: None,
            ledger_seq: None,
            project_session_id: None,
            dynamic_context_tail: None,
            folded_through_user_message_id: None,
            outbound_context_scope: None,
        };
        let engine = Arc::new(
            Engine::open(
                scratch.0.clone(),
                config.clone(),
                Arc::new(NoopObserver),
            )
            .unwrap(),
        );
        engine
            .create_session_with_role(
                "r-1".into(),
                1,
                SessionOrigin::Home,
                None,
                SessionRole::Router,
                None,
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
        engine
            .create_session_with_role(
                "w-1".into(),
                2,
                SessionOrigin::Home,
                None,
                SessionRole::Worker,
                Some("r-1".into()),
                WorkAccessMode::ReadOnly,
            )
            .unwrap();
        assert_eq!(engine.child_sessions("r-1").len(), 1);
        assert_eq!(engine.child_sessions("r-1")[0].id, "w-1");
        assert_eq!(
            engine.child_sessions("r-1")[0].access_mode,
            WorkAccessMode::ReadOnly
        );
        assert_eq!(engine.child_session_ids("r-1"), vec!["w-1".to_owned()]);

        let sub_id = format!("submission-{:032x}", 42_u128);
        let structured_followup = PromptSubmission {
            text: "second question".into(),
            display_text: Some("/demo second question".into()),
            skills: vec![SkillInvocationRef {
                skill_id: "owner/demo@1.0.0".into(),
                display_label: "demo".into(),
            }],
            references: Vec::new(),
            attachments: Vec::new(),
            quote: None,
        };
        let expected_scope =
            TurnScope::project(Some("proj-b".into()), scratch.0.join("proj-b"));
        let item = PendingRouterFollowup {
            submission_id: sub_id,
            text: "/demo second question".into(),
            reply_to_object_id: None,
            created_at_ms: 10,
            submission: Some(structured_followup.clone()),
            turn_scope: Some(expected_scope.clone()),
        };
        assert_eq!(
            engine
                .enqueue_router_followup("r-1", item.clone(), 1)
                .unwrap(),
            EnqueueOutcome::Enqueued
        );
        // Same submission_id is idempotent even when at capacity.
        assert_eq!(
            engine.enqueue_router_followup("r-1", item, 1).unwrap(),
            EnqueueOutcome::Duplicate
        );
        // Different submission_id respects max_len.
        assert_eq!(
            engine
                .enqueue_router_followup(
                    "r-1",
                    PendingRouterFollowup {
                        submission_id: format!("submission-{:032x}", 43_u128),
                        text: "third".into(),
                        reply_to_object_id: None,
                        created_at_ms: 11,
                        submission: None,
                        turn_scope: None,
                    },
                    1,
                )
                .unwrap(),
            EnqueueOutcome::QueueFull
        );
        assert_eq!(engine.submitted_session(42).as_deref(), Some("r-1"));

        // Record dispatch idempotency entry and survive reload.
        engine
            .record_dispatch_request(
                "r-1",
                DispatchRecord {
                    request_id: "req-a".into(),
                    fingerprint: "fp-a".into(),
                    worker_id: "w-1".into(),
                    receipt_id: "rcpt-1".into(),
                    origin_message_id: None,
                    dispatch_identity: None,
                    created_at_ms: 12,
                },
            )
            .unwrap();
        let reopened = Arc::new(
            Engine::open(
                scratch.0.clone(),
                config.clone(),
                Arc::new(NoopObserver),
            )
            .unwrap(),
        );
        assert_eq!(
            reopened
                .lookup_dispatch_request("r-1", "req-a")
                .unwrap()
                .worker_id,
            "w-1"
        );
        let reopened_followups = reopened.pending_router_followups("r-1");
        assert_eq!(reopened_followups.len(), 1);
        assert_eq!(
            reopened_followups[0].submission.as_ref(),
            Some(&structured_followup),
            "PendingRouterFollowup.submission must persist across Engine reload"
        );
        assert_eq!(
            reopened_followups[0].turn_scope.as_ref(),
            Some(&expected_scope),
            "PendingRouterFollowup.turn_scope must persist across Engine reload"
        );
        // Legacy PendingRouterFollowup JSON without `submission` or `turn_scope` deserializes cleanly.
        let legacy_followup: PendingRouterFollowup = serde_json::from_str(
            r#"{"submission_id":"sub-legacy","text":"legacy","created_at_ms":1}"#,
        )
        .expect("deserialize legacy PendingRouterFollowup");
        assert!(legacy_followup.submission.is_none());
        assert!(legacy_followup.turn_scope.is_none());

        // Starting the queued follow-up pops it atomically in Engine::prepare
        // and carries its turn_scope into durable `submission_scopes`.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let fut = reopened
            .start_with_config(
                "r-1".into(),
                PromptTurn::plain("second question"),
                config.clone(),
                Some(echo_stream_fn("answered".into())),
                Some(42),
            )
            .unwrap();
        assert_eq!(
            reopened.pending_router_followups("r-1"),
            Vec::new(),
            "Engine::prepare must atomically pop matched pending_router_followups"
        );
        let sub42 = format!("submission-{:032x}", 42_u128);
        assert_eq!(
            reopened
                .with_session("r-1", |rec| rec
                    .submission_scopes
                    .get(&sub42)
                    .cloned())
                .flatten(),
            Some(expected_scope),
            "Engine::prepare must durably persist turn_scope into submission_scopes"
        );
        let outcome = rt.block_on(fut).unwrap();
        assert_eq!(outcome, LoopOutcome::Completed);
        assert_eq!(reopened.submitted_session(42).as_deref(), Some("r-1"));

        // Atomic removal by submission_id persists across reload and preserves FIFO order.
        let keep = PendingRouterFollowup {
            submission_id: "submission-keep".into(),
            text: "keep me".into(),
            reply_to_object_id: None,
            created_at_ms: 10,
            submission: None,
            turn_scope: None,
        };
        let drop_me = PendingRouterFollowup {
            submission_id: "submission-drop".into(),
            text: "drop me".into(),
            reply_to_object_id: None,
            created_at_ms: 11,
            submission: None,
            turn_scope: Some(TurnScope::home()),
        };
        assert_eq!(
            reopened
                .enqueue_router_followup("r-1", keep.clone(), 4)
                .unwrap(),
            EnqueueOutcome::Enqueued
        );
        assert_eq!(
            reopened
                .enqueue_router_followup("r-1", drop_me.clone(), 4)
                .unwrap(),
            EnqueueOutcome::Enqueued
        );
        assert_eq!(
            reopened
                .remove_router_followup("r-1", "submission-drop")
                .unwrap(),
            Some(drop_me)
        );
        assert_eq!(
            reopened
                .remove_router_followup("r-1", "submission-drop")
                .unwrap(),
            None
        );
        let reloaded =
            Engine::open(scratch.0.clone(), config, Arc::new(NoopObserver))
                .unwrap();
        assert_eq!(
            reloaded.pending_router_followups("r-1"),
            vec![keep.clone()]
        );

        // Explicit scope reconfirmation persists atomically and rolls back on I/O failure.
        let confirmed_scope = TurnScope::project(
            Some("proj-reconfirmed".into()),
            scratch.0.join("proj-rc"),
        );
        assert!(
            reloaded
                .update_router_followup_scope(
                    "r-1",
                    "submission-keep",
                    confirmed_scope.clone(),
                )
                .unwrap()
        );
        assert_eq!(
            reloaded.pending_router_followups("r-1")[0]
                .turn_scope
                .as_ref(),
            Some(&confirmed_scope)
        );
        let mut keep_confirmed = keep;
        keep_confirmed.turn_scope = Some(confirmed_scope);

        // Storage save failure must roll back both FIFO item and updated_at cleanly.
        let index_path = SessionIndex::path(&scratch.0);
        let prev_updated = reloaded
            .with_session("r-1", |rec| rec.updated_at)
            .expect("session exists");
        std::fs::remove_file(&index_path).expect("remove index file");
        std::fs::create_dir_all(&index_path).expect("replace index with dir");
        std::fs::write(index_path.join("blocker"), b"x")
            .expect("populate blocker dir");
        let scope_err = reloaded
            .update_router_followup_scope(
                "r-1",
                "submission-keep",
                TurnScope::home(),
            )
            .expect_err("scope update storage error must fail closed");
        assert!(matches!(scope_err, RunError::Storage(_)));
        assert_eq!(
            reloaded.pending_router_followups("r-1"),
            vec![keep_confirmed.clone()]
        );
        assert_eq!(
            reloaded.with_session("r-1", |rec| rec.updated_at),
            Some(prev_updated)
        );
        let err = reloaded
            .remove_router_followup("r-1", "submission-keep")
            .expect_err("storage error must fail closed");
        assert!(matches!(err, RunError::Storage(_)));
        assert_eq!(
            reloaded.pending_router_followups("r-1"),
            vec![keep_confirmed]
        );
        assert_eq!(
            reloaded.with_session("r-1", |rec| rec.updated_at),
            Some(prev_updated)
        );
        let _ = std::fs::remove_dir_all(&index_path);
    }

    #[test]
    fn record_dispatch_request_bounds_capacity_and_evicts_oldest() {
        let scratch = Scratch::new("dispatch-cap");
        let config = EngineConfig {
            route: ModelRoute::default(),
            api_key: None,
            system: String::new(),
            registry: tools::ToolRegistry::new(),
            cwd: None,
            todos: None,
            delivery_committer: None,
            work_contract: None,
            pre_tool_hook: None,
            pre_activated_tools: Vec::new(),
            committed_wal_seq: None,
            ledger_seq: None,
            project_session_id: None,
            dynamic_context_tail: None,
            folded_through_user_message_id: None,
            outbound_context_scope: None,
        };
        let engine = Arc::new(
            Engine::open(
                scratch.0.clone(),
                config.clone(),
                Arc::new(NoopObserver),
            )
            .unwrap(),
        );
        engine
            .create_session_with_role(
                "r-cap".into(),
                1,
                SessionOrigin::Home,
                None,
                SessionRole::Router,
                None,
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
        let total = engine::MAX_DISPATCH_REQUESTS + 5;
        for idx in 0..total {
            engine
                .record_dispatch_request(
                    "r-cap",
                    DispatchRecord {
                        request_id: format!("req-{idx:04}"),
                        fingerprint: format!("fp-{idx:04}"),
                        worker_id: format!("w-{idx:04}"),
                        receipt_id: format!("rcpt-{idx:04}"),
                        origin_message_id: None,
                        dispatch_identity: None,
                        created_at_ms: 1_000 + idx as u64,
                    },
                )
                .unwrap();
        }
        let reopened =
            Engine::open(scratch.0.clone(), config, Arc::new(NoopObserver))
                .unwrap();
        let persisted = reopened.session("r-cap").unwrap();
        assert_eq!(
            persisted.dispatch_requests.len(),
            engine::MAX_DISPATCH_REQUESTS
        );
        for evicted in 0..5 {
            assert!(
                reopened
                    .lookup_dispatch_request(
                        "r-cap",
                        &format!("req-{evicted:04}")
                    )
                    .is_none(),
                "oldest dispatch record req-{evicted:04} should be evicted"
            );
        }
        for retained in 5..total {
            assert!(
                reopened
                    .lookup_dispatch_request(
                        "r-cap",
                        &format!("req-{retained:04}")
                    )
                    .is_some(),
                "newest dispatch record req-{retained:04} should remain"
            );
        }
    }

    #[test]
    fn suspend_with_card_halts_tool_batch_and_persists_disambiguation_card() {
        let scratch = Scratch::new("suspend-card");
        let second_tool_runs = Arc::new(AtomicUsize::new(0));
        let runs_c = Arc::clone(&second_tool_runs);

        let registry = tools::ToolRegistry::new();
        registry.register(Arc::new(tools::ToolDefinition::new(
            "ask_user_choice",
            "ask choice",
            serde_json::json!({"type":"object"}),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::error(
                        "NEVER",
                        "should be suspended by pre_tool_hook",
                    )
                })
            },
        )));
        registry.register(Arc::new(tools::ToolDefinition::new(
            "dispatch_work",
            "dispatch work",
            serde_json::json!({"type":"object"}),
            move |_args, _ctx| {
                runs_c.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {
                    ToolExecutionResult::success_value(
                        serde_json::json!({"ok":true}),
                    )
                })
            },
        )));

        let hook: PreToolHook = Arc::new(|_call_id, name, _args| {
            if name == "ask_user_choice" {
                PreToolDecision::SuspendWithCard {
                    card: PendingCard::Disambiguation {
                        card_id: "choice-1".into(),
                        created_at_ms: 100,
                        prompt: "Which deck?".into(),
                        impact_boundary: "Only edit selected".into(),
                        options: vec![DisambiguationOption {
                            object_id: "obj-ppt-1".into(),
                            label: "formal.pptx".into(),
                            anchor_summary: "formal.pptx".into(),
                            extension: "pptx".into(),
                        }],
                        allow_multi: false,
                        dispatch_receipt_id: None,
                        submission: None,
                    },
                    reason: "USER_CHOICE_REQUIRED".into(),
                }
            } else {
                PreToolDecision::Allow
            }
        });

        let config = EngineConfig {
            route: ModelRoute::default(),
            api_key: None,
            system: String::new(),
            registry,
            cwd: None,
            todos: None,
            delivery_committer: None,
            work_contract: None,
            pre_tool_hook: Some(hook),
            pre_activated_tools: Vec::new(),
            committed_wal_seq: None,
            ledger_seq: None,
            project_session_id: None,
            dynamic_context_tail: None,
            folded_through_user_message_id: None,
            outbound_context_scope: None,
        };
        let engine = Arc::new(
            Engine::open(
                scratch.0.clone(),
                config.clone(),
                Arc::new(NoopObserver),
            )
            .unwrap(),
        );
        engine.create_session("r-choice".into(), 1).unwrap();

        // Stream emits BOTH `ask_user_choice` AND `dispatch_work` in the same batch;
        // `SuspendWithCard` MUST terminate the batch so `dispatch_work` runs 0 times!
        let stream: rpi_agent::StreamFn = rpi_agent::stream_fn(
            |_model, _ctx, _opts| {
                use rpi_ai::types::{
                    Api, AssistantMessage, AssistantMessageEvent, Content,
                    DoneReason, StopReason, ToolCall, ToolCallType,
                };
                let mut msg = AssistantMessage::empty(
                    Api::OpenaiCompletions,
                    "test",
                    "test",
                    1,
                );
                msg.stop_reason = StopReason::ToolUse;
                msg.content = vec![
                    Content::ToolCall(ToolCall {
                        kind: ToolCallType,
                        id: "call-choice".into(),
                        name: "ask_user_choice".into(),
                        arguments: serde_json::json!({}),
                        thought_signature: None,
                        namespace: None,
                        recorded: None,
                    }),
                    Content::ToolCall(ToolCall {
                        kind: ToolCallType,
                        id: "call-dispatch".into(),
                        name: "dispatch_work".into(),
                        arguments: serde_json::json!({"brief": "should not run"}),
                        thought_signature: None,
                        namespace: None,
                        recorded: None,
                    }),
                ];
                let (mut producer, consumer) =
                    rpi_ai::event_stream::create_assistant_message_event_stream(
                    );
                tokio::spawn(async move {
                    producer
                        .push(AssistantMessageEvent::Start {
                            partial: Arc::new(msg.clone()),
                        })
                        .await;
                    producer
                        .push(AssistantMessageEvent::Done {
                            reason: DoneReason::ToolUse,
                            message: msg,
                        })
                        .await;
                });
                consumer
            },
        );

        let rt = tokio::runtime::Runtime::new().unwrap();
        let fut = engine
            .start_with_config(
                "r-choice".into(),
                PromptTurn::plain("change the date"),
                config,
                Some(stream),
                Some(99),
            )
            .unwrap();
        let outcome = rt.block_on(fut).unwrap();
        assert_eq!(outcome, LoopOutcome::WaitingForUser);
        assert_eq!(
            second_tool_runs.load(Ordering::SeqCst),
            0,
            "SuspendWithCard must halt remaining tools in the same batch"
        );
        let rec = engine.session("r-choice").unwrap();
        assert_eq!(rec.status, TurnState::WaitingForUser);
        assert_eq!(rec.pending_cards.len(), 1);
        assert_eq!(rec.pending_cards[0].card_id(), "choice-1");
    }

    #[test]
    fn dispatch_origin_and_submission_attribution_roundtrip_and_survive_compaction()
     {
        let scratch = Scratch::new("dispatch-origin-compact");
        let queue = AcceptanceQueue::new(&scratch.0);
        let origin = DispatchOrigin {
            router_session_id: Some("r-1".into()),
            origin_message_id: Some("submission-0001".into()),
            dispatch_identity: Some("req:req-origin".into()),
            dispatch_fingerprint: Some("fp-origin".into()),
            ..DispatchOrigin::default()
        };
        let accepted = queue
            .accept_strict_with_origin(
                "w-1",
                "fetch weather",
                Some("req-origin"),
                origin,
                100,
            )
            .expect("accept with origin");
        assert_eq!(accepted.router_session_id.as_deref(), Some("r-1"));
        assert_eq!(
            accepted.origin_message_id.as_deref(),
            Some("submission-0001")
        );
        assert_eq!(
            accepted.dispatch_identity.as_deref(),
            Some("req:req-origin")
        );
        assert_eq!(accepted.dispatch_fingerprint.as_deref(), Some("fp-origin"));

        let found = queue
            .find_by_dispatch_identity("r-1", Some("req:req-origin"), None)
            .expect("lookup by dispatch_identity")
            .expect("receipt present");
        assert_eq!(found.id, accepted.id);
        assert_eq!(found.origin_message_id.as_deref(), Some("submission-0001"));

        // Exhaust with intermediate release+renew so compaction genuinely
        // shrinks the journal, then retry dead & compact -> origin survives.
        queue
            .take(&accepted.id, "att-0", 105, 5_000)
            .unwrap()
            .unwrap();
        queue.release(&accepted.id, "att-0", 106, 0).unwrap();
        queue
            .take(&accepted.id, "att-1", 110, 5_000)
            .unwrap()
            .unwrap();
        queue
            .renew_lease(&accepted.id, "att-1", 115, 5_000)
            .unwrap();
        queue.give_up(&accepted.id, "att-1", 120).unwrap();
        let retried = queue.retry_dead(&accepted.id, 130).unwrap().unwrap();
        assert_eq!(
            retried.origin_message_id.as_deref(),
            Some("submission-0001")
        );
        assert_eq!(
            retried.dispatch_identity.as_deref(),
            Some("req:req-origin")
        );
        assert!(queue.compact_with_thresholds(1, 1).unwrap());
        let compacted = queue.get(&retried.id).unwrap().unwrap();
        assert_eq!(
            compacted.origin_message_id.as_deref(),
            Some("submission-0001")
        );
        assert_eq!(compacted.router_session_id.as_deref(), Some("r-1"));

        let legacy: SessionRecord =
            serde_json::from_str(r#"{"id":"legacy-attr","messages":[]}"#)
                .unwrap();
        assert!(legacy.submission_attributions.is_empty());
        assert!(legacy.receipt_attributions.is_empty());
        assert!(legacy.card_origins.is_empty());
    }
}
