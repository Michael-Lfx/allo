//! Plan W1B acceptance & hostile regression tests:
//! - Scaled args-only cycle guard (8 identical / 5 all-error / 4 A-B-A-B / 12 zero-commit stall + neutral error non-reset)
//! - Side-effect retry red line (write / WAL intent / irreversible / timeout -> 0 retries `needs_verification`; read-only 502 AIMD backoff; `Retry-After > 10s` stop)
//! - Dual-breakpoint prompt cache fence (5-turn identical tool-definition hash & Breakpoint #1 invariance + `ContextLimitExceeded` zero-rollback written-file preservation)
//! - Per-session JSONL store & one-time legacy `history.json` migration, crash tail recovery, archive GC, O(1) single-session append
//! - `OpenAiModelProvider` (`ModelProvider`) `PinnedModelId` enforcement & `stopReason == "length"` truncated tool-call interception

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use flowy_agent_core::engine::{Engine, EngineConfig, TurnObserver};
use flowy_agent_core::loop_runner::{
    CoreSkillRef, CycleGuard, CycleGuardThresholds, CycleTrip,
    IncompleteStopReason, LoopOutcome, ModelRoute, PreToolDecision,
    PromptCacheFence, RetryBoundaryContext, RetryBoundaryController,
    RetryDecision, RetryErrorKind, RetryRedLine, ToolEffectClass,
    ToolOutcomeClass, TurnRequest, args_only_call_signature, run_turn,
    stable_truncate_chars,
};
use flowy_agent_core::provider_contract::{
    ModelProvider, ModelRequest, ModelStreamEvent, PinnedModelId, PriorityHint,
    ProviderError,
};
use flowy_agent_core::retry_policy::{FailureClass, classify_failure};
use flowy_agent_core::session::{
    SessionIndex, SessionOrigin, SessionRecord, TurnState,
    legacy_migrated_backup_path,
};
use flowy_agent_core::tools::{RegistryTool, ToolDefinition, ToolRegistry};
use flowy_agent_core::transport::{
    OpenAiModelProvider, TRUNCATED_TOOL_CALL_ARGS_CODE,
};
use flowy_agent_core::types::{
    CancelToken, ContentBlock, Message, MessageSource, Role,
    ToolExecutionResult, ToolRunContext,
};
use flowy_core::monotonic_clock::{FakeMonotonicClock, MonotonicClock};
use futures::StreamExt;
use rpi_agent::{AgentTool, CollectorEmitter};
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    ErrorReason, StopReason, ToolCall, ToolCallType, Usage,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "flowy-w1b-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        Self(root)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct NoopObserver;
impl TurnObserver for NoopObserver {}

fn test_route() -> ModelRoute {
    ModelRoute {
        provider: "flowy".into(),
        model: "gpt-4.1-2025-04-14".into(),
        base_url: "https://example.invalid/claw/v1".into(),
        ..ModelRoute::default()
    }
}

fn make_agent_tool(def: ToolDefinition) -> Arc<dyn AgentTool> {
    let registry = ToolRegistry::new();
    let def = Arc::new(def);
    registry.register(Arc::clone(&def));
    Arc::new(
        RegistryTool::new(
            registry,
            def,
            ToolRunContext {
                signal: CancelToken::new(),
                agent_id: None,
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin: SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            },
        )
        .unwrap(),
    )
}

fn emit_tool_call_msg(
    model_id: String,
    call_id: String,
    tool_name: &str,
    arguments: serde_json::Value,
    usage: Usage,
) -> rpi_ai::event_stream::AssistantMessageEventStream {
    let mut msg = AssistantMessage::empty(
        Api::Other("test".into()),
        "flowy",
        model_id,
        0,
    );
    msg.stop_reason = StopReason::ToolUse;
    msg.usage = usage;
    msg.content = vec![Content::ToolCall(ToolCall {
        kind: ToolCallType,
        id: call_id,
        name: tool_name.to_owned(),
        arguments,
        thought_signature: None,
        namespace: None,
        recorded: None,
    })];
    let (mut producer, consumer) =
        rpi_ai::event_stream::create_assistant_message_event_stream();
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
}

// =========================================================================
// 1. Scaled args-only cycle guard & zero-commit stall watchdog
// =========================================================================

#[test]
fn cycle_guard_thresholds_scale_with_max_turns_and_ignore_volatile_results() {
    let t30 = CycleGuardThresholds::for_max_turns(30);
    assert_eq!(t30.identical_call_limit, 8);
    assert_eq!(t30.consecutive_all_error_limit, 5);
    assert_eq!(t30.alternating_cycle_rounds, 4);
    assert_eq!(t30.zero_commit_stall_steps, 12);

    let t60 = CycleGuardThresholds::for_max_turns(60);
    assert_eq!(t60.identical_call_limit, 16);
    assert_eq!(t60.consecutive_all_error_limit, 10);
    assert_eq!(t60.alternating_cycle_rounds, 8);
    assert_eq!(t60.zero_commit_stall_steps, 24);

    // Identical canonical args hash identically regardless of key order or float-int drift.
    let sig_a = args_only_call_signature(
        "read_file",
        &serde_json::json!({"path": "a.rs", "limit": 50}),
    );
    let sig_b = args_only_call_signature(
        "read_file",
        &serde_json::json!({"limit": 50.0, "path": "a.rs"}),
    );
    assert_eq!(sig_a, sig_b);
    assert_eq!(sig_a.len(), 64);

    // Neutral error (user denial / cancel) neither increments nor resets streak.
    let mut guard = CycleGuard::new(30);
    for i in 0..3 {
        let trip = guard.record_turn(
            &[("bash".into(), serde_json::json!({"cmd": format!("c{i}")}))],
            &[ToolOutcomeClass::Error],
            Some(0),
        );
        assert!(trip.is_none());
    }
    assert_eq!(guard.consecutive_all_error_turns(), 3);
    assert_eq!(guard.zero_commit_steps(), 3);

    // Insert neutral user denial: counters MUST remain 3 (not 4, not 0).
    let neutral_trip = guard.record_turn(
        &[("bash".into(), serde_json::json!({"cmd": "rm -rf"}))],
        &[ToolOutcomeClass::Neutral],
        Some(0),
    );
    assert!(neutral_trip.is_none());
    assert_eq!(guard.consecutive_all_error_turns(), 3);
    assert_eq!(guard.zero_commit_steps(), 3);

    // 4th real error -> still below 5.
    assert!(
        guard
            .record_turn(
                &[("bash".into(), serde_json::json!({"cmd": "c3"}))],
                &[ToolOutcomeClass::Error],
                Some(0),
            )
            .is_none()
    );
    assert_eq!(guard.consecutive_all_error_turns(), 4);

    // 5th real error -> trips exactly at 5!
    let trip = guard.record_turn(
        &[("bash".into(), serde_json::json!({"cmd": "c4"}))],
        &[ToolOutcomeClass::Error],
        Some(0),
    );
    assert_eq!(
        trip,
        Some(CycleTrip::ConsecutiveAllErrors {
            streak: 5,
            limit: 5
        })
    );
}

#[tokio::test]
async fn run_turn_trips_at_8th_identical_args_despite_volatile_mtime_pid_results()
 {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_stream = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = calls_stream.fetch_add(1, Ordering::SeqCst);
        let args = if idx.is_multiple_of(2) {
            serde_json::json!({"path": "status.log", "lines": 20})
        } else {
            serde_json::json!({"lines": 20.0, "path": "status.log"})
        };
        emit_tool_call_msg(
            model.id.clone(),
            format!("same-{idx}"),
            "poll_status",
            args,
            Usage::zero(),
        )
    });

    let tool_runs = Arc::new(AtomicUsize::new(0));
    let tool_runs_ref = Arc::clone(&tool_runs);
    let tool = make_agent_tool(
        ToolDefinition::new(
            "poll_status",
            "returns volatile mtime and pid every time",
            serde_json::json!({"type": "object"}),
            move |_args, _ctx| {
                let n = tool_runs_ref.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    ToolExecutionResult::success_value(serde_json::json!({
                        "mtime": 1_765_000_000 + n,
                        "pid": 40_000 + n,
                        "nonce": format!("volatile-{n}"),
                    }))
                })
            },
        )
        .with_read_only(true),
    );

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            prompt: "poll until ready".into(),
            route: test_route(),
            tools: vec![tool],
            read_only_tools: HashSet::from(["poll_status".to_owned()]),
            max_turns: Some(30),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, LoopOutcome::Failed);
    let err = res.error.as_deref().unwrap();
    assert!(err.contains("CYCLE_GUARD_TRIPPED"), "got: {err}");
    assert!(err.contains("8/8"), "must trip exactly on 8th call: {err}");
    assert_eq!(calls.load(Ordering::SeqCst), 8);
    assert_eq!(tool_runs.load(Ordering::SeqCst), 8);
    assert_eq!(classify_failure(err), FailureClass::Deterministic);
}

#[tokio::test]
async fn run_turn_trips_at_5th_all_error_and_user_denial_neither_increments_nor_resets()
 {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_stream = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = calls_stream.fetch_add(1, Ordering::SeqCst);
        let tool_name = if idx == 3 { "gated_op" } else { "probe_op" };
        emit_tool_call_msg(
            model.id.clone(),
            format!("err-call-{idx}"),
            tool_name,
            serde_json::json!({"step": idx}),
            Usage::zero(),
        )
    });

    let probe_tool = make_agent_tool(ToolDefinition::new(
        "probe_op",
        "always returns distinct error",
        serde_json::json!({"type": "object"}),
        |args, _ctx| {
            Box::pin(async move {
                ToolExecutionResult::error(
                    "PROBE_FAIL",
                    format!("distinct failure for {}", args.arguments),
                )
            })
        },
    ));
    let gated_tool = make_agent_tool(ToolDefinition::new(
        "gated_op",
        "blocked by user denial",
        serde_json::json!({"type": "object"}),
        |_args, _ctx| {
            Box::pin(async {
                ToolExecutionResult::success_text("ok", serde_json::json!({}))
            })
        },
    ));

    let pre_hook: flowy_agent_core::PreToolHook =
        Arc::new(|_id, name, _args| {
            if name == "gated_op" {
                PreToolDecision::Deny {
                    reason: "USER_DENIED: user declined action".into(),
                }
            } else {
                PreToolDecision::Allow
            }
        });

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            prompt: "keep trying".into(),
            route: test_route(),
            tools: vec![probe_tool, gated_tool],
            pre_tool_hook: Some(pre_hook),
            max_turns: Some(30),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, LoopOutcome::Failed);
    let err = res.error.as_deref().unwrap();
    assert!(err.contains("CYCLE_GUARD_TRIPPED"), "got: {err}");
    assert!(
        err.contains("5/5"),
        "expected 5/5 consecutive all-error trip: {err}"
    );
    // 3 real errors + 1 neutral user denial + 2 more real errors = 6 turns total.
    assert_eq!(calls.load(Ordering::SeqCst), 6);
}

#[tokio::test]
async fn run_turn_trips_at_4th_alternating_abab_round_and_12_step_zero_commit_stall()
 {
    // Part A: 4 rounds of A-B-A-B (8 turns total).
    let ab_calls = Arc::new(AtomicUsize::new(0));
    let ab_ref = Arc::clone(&ab_calls);
    let ab_stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = ab_ref.fetch_add(1, Ordering::SeqCst);
        let (name, args) = if idx.is_multiple_of(2) {
            ("tool_a", serde_json::json!({"target": "alpha"}))
        } else {
            ("tool_b", serde_json::json!({"target": "beta"}))
        };
        emit_tool_call_msg(
            model.id.clone(),
            format!("ab-{idx}"),
            name,
            args,
            Usage::zero(),
        )
    });
    let mk_ok = |name: &'static str| {
        make_agent_tool(ToolDefinition::new(
            name,
            "ok",
            serde_json::json!({"type": "object"}),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::success_text(
                        "ok",
                        serde_json::json!({"ok": true}),
                    )
                })
            },
        ))
    };
    let (emitter, _events) = CollectorEmitter::new();
    let ab_res = run_turn(
        TurnRequest {
            prompt: "flip flop".into(),
            route: test_route(),
            tools: vec![mk_ok("tool_a"), mk_ok("tool_b")],
            max_turns: Some(30),
            ..TurnRequest::default()
        },
        ab_stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(ab_res.outcome, LoopOutcome::Failed);
    let ab_err = ab_res.error.as_deref().unwrap();
    assert!(
        ab_err.contains("A-B-A-B") && ab_err.contains("4/4"),
        "expected 4/4 alternating cycle trip: {ab_err}"
    );
    assert_eq!(ab_calls.load(Ordering::SeqCst), 8);

    // Part B: 12-step zero-commit high-entropy stall watchdog (all args unique!).
    let stall_calls = Arc::new(AtomicUsize::new(0));
    let stall_ref = Arc::clone(&stall_calls);
    let stall_stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = stall_ref.fetch_add(1, Ordering::SeqCst);
        emit_tool_call_msg(
            model.id.clone(),
            format!("entropy-{idx}"),
            "tool_a",
            serde_json::json!({"unique_probe": idx, "nonce": format!("n-{idx}")}),
            Usage::zero(),
        )
    });
    let wal_seq = Arc::new(AtomicU64::new(7));
    let wal_obs = Arc::clone(&wal_seq);
    let (emitter2, _events2) = CollectorEmitter::new();
    let stall_res = run_turn(
        TurnRequest {
            prompt: "high entropy spin".into(),
            route: test_route(),
            tools: vec![mk_ok("tool_a")],
            max_turns: Some(30),
            committed_wal_seq: Some(Arc::new(move || {
                wal_obs.load(Ordering::SeqCst)
            })),
            ..TurnRequest::default()
        },
        stall_stream,
        Arc::new(emitter2),
    )
    .await
    .unwrap();
    assert_eq!(stall_res.outcome, LoopOutcome::Failed);
    let stall_err = stall_res.error.as_deref().unwrap();
    assert!(
        stall_err.contains("zero-commit stall") && stall_err.contains("12/12"),
        "expected 12/12 zero-commit stall trip: {stall_err}"
    );
    assert_eq!(stall_calls.load(Ordering::SeqCst), 12);

    // Positive control: WAL commit at step 10 resets zero-commit stall counter
    // so a 14-step task finishes cleanly!
    let prog_calls = Arc::new(AtomicUsize::new(0));
    let prog_ref = Arc::clone(&prog_calls);
    let prog_wal = Arc::new(AtomicU64::new(1));
    let prog_wal_tool = Arc::clone(&prog_wal);
    let prog_wal_obs = Arc::clone(&prog_wal);
    let prog_stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = prog_ref.fetch_add(1, Ordering::SeqCst);
        if idx < 14 {
            emit_tool_call_msg(
                model.id.clone(),
                format!("prog-{idx}"),
                "progress_tool",
                serde_json::json!({"step": idx}),
                Usage::zero(),
            )
        } else {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model.id.clone(),
                0,
            );
            msg.stop_reason = StopReason::Stop;
            msg.content = vec![Content::text("all done")];
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message: msg,
                    })
                    .await;
            });
            consumer
        }
    });
    let prog_tool = make_agent_tool(ToolDefinition::new(
        "progress_tool",
        "commits wal at step 9",
        serde_json::json!({"type": "object"}),
        move |args, _ctx| {
            let wal = Arc::clone(&prog_wal_tool);
            Box::pin(async move {
                if args.arguments["step"] == 9 {
                    wal.fetch_add(1, Ordering::SeqCst);
                }
                ToolExecutionResult::success_text("ok", serde_json::json!({}))
            })
        },
    ));
    let (emitter3, _events3) = CollectorEmitter::new();
    let prog_res = run_turn(
        TurnRequest {
            prompt: "long task with progress".into(),
            route: test_route(),
            tools: vec![prog_tool],
            max_turns: Some(30),
            committed_wal_seq: Some(Arc::new(move || {
                prog_wal_obs.load(Ordering::SeqCst)
            })),
            ..TurnRequest::default()
        },
        prog_stream,
        Arc::new(emitter3),
    )
    .await
    .unwrap();
    assert_eq!(prog_res.outcome, LoopOutcome::Completed);
}

// =========================================================================
// 2. Side-effect retry red line & read-only AIMD backoff with MonotonicClock
// =========================================================================

#[tokio::test]
async fn retry_boundary_readonly_502_aimd_succeeds_retry_after_15s_stops_and_write_zero_retries()
 {
    let clock = Arc::new(FakeMonotonicClock::new(10_000));
    let clock_handle = Arc::clone(&clock);
    let clock_trait: Arc<dyn MonotonicClock> = clock_handle;
    let mut ctrl = RetryBoundaryController::new(clock_trait)
        .with_base_delay(Duration::from_millis(200))
        .with_max_retries(3);

    // 1. Read-only HTTP 502 fails twice then succeeds via AIMD backoff on FakeMonotonicClock.
    let attempts = Arc::new(AtomicUsize::new(0));
    let observed_delays = Arc::new(Mutex::new(Vec::<Duration>::new()));
    let attempts_op = Arc::clone(&attempts);
    let delays_wait = Arc::clone(&observed_delays);
    let clock_wait = Arc::clone(&clock);
    let result = ctrl
        .execute_with_waiter(
            &RetryBoundaryContext::read_only(),
            move |_prior| {
                let n = attempts_op.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 2 {
                        Err(RetryErrorKind::TransientUpstream {
                            status_code: Some(502),
                            message: "HTTP 502 Bad Gateway".into(),
                        })
                    } else {
                        Ok("recovered-payload")
                    }
                }
            },
            move |deadline, delay| {
                let delays = Arc::clone(&delays_wait);
                let clk = Arc::clone(&clock_wait);
                async move {
                    assert!(!deadline.is_expired(clk.now()));
                    clk.advance(delay);
                    assert!(deadline.is_expired(clk.now()));
                    delays.lock().unwrap().push(delay);
                }
            },
        )
        .await;
    assert_eq!(result, Ok("recovered-payload"));
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    assert_eq!(
        *observed_delays.lock().unwrap(),
        vec![Duration::from_millis(200), Duration::from_millis(400)]
    );
    assert_eq!(clock.now().as_millis(), 10_600);
    // Window halved 4 -> 2 -> 1 during 2 errors, then additive-increased 1 -> 2 on success.
    assert_eq!(ctrl.concurrency_window(), 2);

    // 2. Read-only Retry-After = 15s (> 10s ceiling) stops immediately for user (0 retries).
    let ra_attempts = Arc::new(AtomicUsize::new(0));
    let ra_op = Arc::clone(&ra_attempts);
    let ra_res: Result<(), RetryDecision> = ctrl
        .execute_with_waiter(
            &RetryBoundaryContext::read_only(),
            move |_| {
                ra_op.fetch_add(1, Ordering::SeqCst);
                async {
                    Err(RetryErrorKind::RateLimited {
                        retry_after: Some(Duration::from_secs(15)),
                        message: "429 Too Many Requests".into(),
                    })
                }
            },
            |_deadline, _delay| async {
                panic!("Retry-After > 10s must never sleep or retry");
            },
        )
        .await;
    assert_eq!(ra_attempts.load(Ordering::SeqCst), 1);
    assert!(matches!(
        ra_res,
        Err(RetryDecision::StopForUser { retry_after, .. })
            if retry_after == Duration::from_secs(15)
    ));

    // Boundary check: Retry-After == 10s is still allowed to auto-retry.
    let eq10 = ctrl.evaluate(
        &RetryBoundaryContext::read_only(),
        &RetryErrorKind::RateLimited {
            retry_after: Some(Duration::from_secs(10)),
            message: "429".into(),
        },
        0,
    );
    assert!(matches!(
        eq10,
        RetryDecision::RetryAfter { delay, .. } if delay == Duration::from_secs(10)
    ));

    // 3. Write tool timeout -> 0 auto-retries -> immediate `needs_verification`.
    let write_attempts = Arc::new(AtomicUsize::new(0));
    let write_op = Arc::clone(&write_attempts);
    let write_res: Result<(), RetryDecision> = ctrl
        .execute_with_waiter(
            &RetryBoundaryContext::write_tool(),
            move |_| {
                write_op.fetch_add(1, Ordering::SeqCst);
                async {
                    Err(RetryErrorKind::Timeout {
                        message: "write tool timed out".into(),
                    })
                }
            },
            |_deadline, _delay| async {
                panic!("write tool timeout must have 0 auto-retries");
            },
        )
        .await;
    assert_eq!(write_attempts.load(Ordering::SeqCst), 1);
    assert!(matches!(
        write_res,
        Err(RetryDecision::NeedsVerification {
            red_line: RetryRedLine::WriteTool,
            ..
        })
    ));

    // 4. WAL `intent` recorded + 502 -> 0 auto-retries -> immediate `needs_verification`.
    let wal_ctx = RetryBoundaryContext {
        effect_class: ToolEffectClass::ReadOnly,
        wal_intent_recorded: true,
        irreversible_external_action: false,
    };
    let wal_decision = ctrl.evaluate(
        &wal_ctx,
        &RetryErrorKind::TransientUpstream {
            status_code: Some(502),
            message: "HTTP 502".into(),
        },
        0,
    );
    assert!(matches!(
        wal_decision,
        RetryDecision::NeedsVerification {
            red_line: RetryRedLine::WalIntentRecorded,
            ..
        }
    ));

    // 5. Irreversible external action + 502 -> 0 auto-retries -> `needs_verification`.
    let ext_ctx = RetryBoundaryContext {
        effect_class: ToolEffectClass::ReadOnly,
        wal_intent_recorded: false,
        irreversible_external_action: true,
    };
    let ext_decision = ctrl.evaluate(
        &ext_ctx,
        &RetryErrorKind::TransientUpstream {
            status_code: Some(502),
            message: "HTTP 502".into(),
        },
        0,
    );
    assert!(matches!(
        ext_decision,
        RetryDecision::NeedsVerification {
            red_line: RetryRedLine::IrreversibleExternalAction,
            ..
        }
    ));

    // 6. Read-only Timeout -> 0 auto-retries -> `needs_verification`.
    let ro_timeout = ctrl.evaluate(
        &RetryBoundaryContext::read_only(),
        &RetryErrorKind::Timeout {
            message: "request timed out".into(),
        },
        0,
    );
    assert!(matches!(
        ro_timeout,
        RetryDecision::NeedsVerification {
            red_line: RetryRedLine::Timeout,
            ..
        }
    ));
}

// =========================================================================
// 3. Dual-breakpoint prompt cache stability & ContextLimitExceeded protection
// =========================================================================

#[tokio::test]
async fn five_turn_run_keeps_tool_hash_and_breakpoint_1_invariant_and_records_cache_telemetry()
 {
    let seen_hashes = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_order = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let hashes_ref = Arc::clone(&seen_hashes);
    let order_ref = Arc::clone(&seen_order);
    let turn_counter = Arc::new(AtomicUsize::new(0));
    let turn_ref = Arc::clone(&turn_counter);

    let stream = rpi_agent::stream_fn(move |model, ctx, _| {
        let idx = turn_ref.fetch_add(1, Ordering::SeqCst);
        hashes_ref
            .lock()
            .unwrap()
            .push(PromptCacheFence::tool_definitions_sha256(&ctx.tools));
        order_ref
            .lock()
            .unwrap()
            .push(ctx.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>());
        let usage = Usage {
            input: 200,
            output: 30,
            cache_read: if idx == 0 { 0 } else { 1_000 },
            cache_write: if idx == 0 { 1_000 } else { 0 },
            ..Usage::zero()
        };
        if idx < 4 {
            emit_tool_call_msg(
                model.id.clone(),
                format!("cache-turn-{idx}"),
                "alpha_tool",
                serde_json::json!({"step": idx}),
                usage,
            )
        } else {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model.id.clone(),
                0,
            );
            msg.stop_reason = StopReason::Stop;
            msg.usage = usage;
            msg.content = vec![Content::text("done after 5 turns")];
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            tokio::spawn(async move {
                producer
                    .push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message: msg,
                    })
                    .await;
            });
            consumer
        }
    });

    let mk_tool = |name: &'static str| {
        make_agent_tool(
            ToolDefinition::new(
                name,
                "stable tool",
                serde_json::json!({
                    "type": "object",
                    "properties": {"step": {"type": "integer"}}
                }),
                |_args, _ctx| {
                    Box::pin(async {
                        ToolExecutionResult::success_text(
                            "ok",
                            serde_json::json!({}),
                        )
                    })
                },
            )
            .with_read_only(true),
        )
    };

    // Intentionally pass unsorted tool list; PromptCacheFence MUST sort lexicographically
    // and never prune top tools across turns.
    let tools = vec![
        mk_tool("zeta_tool"),
        mk_tool("alpha_tool"),
        mk_tool("mid_tool"),
    ];
    let skill = CoreSkillRef {
        skill_id: "core-workflow".into(),
        version: "1.4.0".into(),
        content: "Always cite verified files.".into(),
    };

    // Also verify PromptCacheFence directly: Breakpoint #1 invariant, Breakpoint #2 rolls forward,
    // trailing dynamic block placed strictly after Breakpoint #2.
    let mut fence = PromptCacheFence::freeze(
        "system",
        &tools,
        std::slice::from_ref(&skill),
    )
    .expect("freeze with pinned skill");
    let bp1 = fence.breakpoint_1_byte_offset();
    assert!(bp1 > 0);
    let l1 = fence.plan_turn(2, Some("ts=1".into()), &tools);
    let l2 = fence.plan_turn(5, Some("ts=2".into()), &tools);
    assert_eq!(l1.breakpoint_1_byte_offset, bp1);
    assert_eq!(l2.breakpoint_1_byte_offset, bp1);
    assert_eq!(l1.tool_manifest_sha256, l2.tool_manifest_sha256);
    assert!(l2.breakpoint_2_message_index > l1.breakpoint_2_message_index);
    assert_eq!(l2.trailing_dynamic_block.as_deref(), Some("ts=2"));
    assert_eq!(fence.telemetry().prefix_drift_count, 0);

    // Floating skill version must be rejected.
    assert!(
        PromptCacheFence::freeze(
            "system",
            &tools,
            &[CoreSkillRef {
                skill_id: "bad-skill".into(),
                version: "latest".into(),
                content: "x".into(),
            }]
        )
        .is_err()
    );

    // Byte-stable truncation check.
    let t1 = stable_truncate_chars("abcdefghij", 4).unwrap();
    let t2 = stable_truncate_chars("abcdefghij", 4).unwrap();
    assert_eq!(t1, t2);

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            system: "base system prompt".into(),
            prompt: "run 5 turns".into(),
            route: test_route(),
            tools,
            read_only_tools: HashSet::from([
                "alpha_tool".to_owned(),
                "mid_tool".to_owned(),
                "zeta_tool".to_owned(),
            ]),
            core_skills: vec![skill],
            dynamic_context_tail: Some("[DynamicTail] cwd=/work".into()),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, LoopOutcome::Completed);
    let hashes = seen_hashes.lock().unwrap().clone();
    assert_eq!(hashes.len(), 5);
    assert!(
        hashes.iter().all(|h| h == &hashes[0]),
        "all 5 turns must share identical tool-definition SHA-256: {hashes:?}"
    );
    let orders = seen_order.lock().unwrap().clone();
    for ord in &orders {
        assert_eq!(
            ord,
            &vec![
                "alpha_tool".to_owned(),
                "mid_tool".to_owned(),
                "zeta_tool".to_owned()
            ]
        );
    }
    assert_eq!(res.cache_telemetry.turns_observed, 5);
    assert_eq!(res.cache_telemetry.prefix_drift_count, 0);
    assert_eq!(res.cache_telemetry.total_cache_read_input_tokens, 4_000);
    assert!(res.cache_telemetry.cache_read_ratio() > 0.5);
}

#[tokio::test]
async fn context_limit_exceeded_preserves_written_files_intact_without_rollback()
 {
    let scratch = Scratch::new("ctx-limit-no-rollback");
    let workspace = scratch.0.clone();
    let report_path = workspace.join("report.md");
    let csv_path = workspace.join("metrics.csv");

    let turn_idx = Arc::new(AtomicUsize::new(0));
    let turn_ref = Arc::clone(&turn_idx);
    let report_str = report_path.to_string_lossy().into_owned();
    let csv_str = csv_path.to_string_lossy().into_owned();
    let report_s = report_str.clone();
    let csv_s = csv_str.clone();

    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = turn_ref.fetch_add(1, Ordering::SeqCst);
        match idx {
            0 => emit_tool_call_msg(
                model.id.clone(),
                "w-1".into(),
                "write_file",
                serde_json::json!({
                    "path": report_s,
                    "content": "# Q4 Report\nverified figures\n"
                }),
                Usage::zero(),
            ),
            1 => emit_tool_call_msg(
                model.id.clone(),
                "w-2".into(),
                "write_file",
                serde_json::json!({
                    "path": csv_s,
                    "content": "quarter,revenue\nQ4,1428500\n"
                }),
                Usage::zero(),
            ),
            _ => {
                let mut err = AssistantMessage::empty(
                    Api::OpenaiCompletions,
                    "flowy",
                    model.id.clone(),
                    0,
                );
                err.stop_reason = StopReason::Error;
                err.error_message = Some(
                    r#"http error 400: {"error":{"code":"context_length_exceeded","message":"maximum context length is 128000 tokens"}}"#
                        .into(),
                );
                let (mut producer, consumer) =
                    rpi_ai::event_stream::create_assistant_message_event_stream(
                    );
                tokio::spawn(async move {
                    producer
                        .push(AssistantMessageEvent::Error {
                            reason: ErrorReason::Error,
                            error: err,
                        })
                        .await;
                });
                consumer
            }
        }
    });

    let write_tool = make_agent_tool(ToolDefinition::new(
        "write_file",
        "write content to disk",
        serde_json::json!({"type": "object"}),
        |args, _ctx| {
            Box::pin(async move {
                let path = args.arguments["path"].as_str().unwrap_or("");
                let content = args.arguments["content"].as_str().unwrap_or("");
                fs::write(path, content).unwrap();
                ToolExecutionResult::success_text(
                    format!("wrote {path}"),
                    serde_json::json!({"written": path}),
                )
            })
        },
    ));

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            prompt: "generate report and metrics".into(),
            route: test_route(),
            tools: vec![write_tool],
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, LoopOutcome::Failed);
    let err = res.error.as_deref().unwrap();
    assert!(
        err.starts_with("incomplete: context_limit_exceeded"),
        "expected explicit incomplete context_limit_exceeded, got: {err}"
    );
    assert_eq!(
        res.incomplete,
        Some(IncompleteStopReason::ContextLimitExceeded {
            written_files: vec![report_str.clone(), csv_str.clone()],
        })
    );
    assert_eq!(res.written_files, vec![report_str, csv_str]);

    // Files MUST remain 100% intact on disk (NEVER auto-rolled back).
    assert_eq!(
        fs::read_to_string(&report_path).unwrap(),
        "# Q4 Report\nverified figures\n"
    );
    assert_eq!(
        fs::read_to_string(&csv_path).unwrap(),
        "quarter,revenue\nQ4,1428500\n"
    );
}

// =========================================================================
// 4. Legacy history.json one-time migration, per-session O(1) append,
//    truncated-tail crash recovery, and N-day archive GC
// =========================================================================

#[test]
fn legacy_history_migrates_once_and_single_session_append_touches_only_its_jsonl()
 {
    let scratch = Scratch::new("jsonl-migration");
    let mut legacy_sessions = Vec::new();
    for idx in 0..40_u64 {
        legacy_sessions.push(SessionRecord {
            id: format!("sess-{idx:02}"),
            title: format!("Session {idx}"),
            titled: true,
            updated_at: 1_000 + idx,
            status: TurnState::Completed,
            messages: vec![Message {
                id: format!("m-{idx}"),
                role: Role::User,
                content: vec![ContentBlock::text(format!("hello {idx}"))],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some(format!("turn-{idx}")),
                submission: None,
            }],
            ..SessionRecord::default()
        });
    }
    let legacy = SessionIndex {
        active: Some("sess-00".into()),
        sessions: legacy_sessions,
        ..SessionIndex::default()
    };
    let legacy_path = SessionIndex::legacy_history_path(&scratch.0);
    fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    fs::write(&legacy_path, serde_json::to_vec_pretty(&legacy).unwrap())
        .unwrap();

    let cfg = EngineConfig {
        route: test_route(),
        api_key: None,
        system: String::new(),
        registry: ToolRegistry::new(),
        cwd: None,
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
    };
    let engine =
        Engine::open(scratch.0.clone(), cfg.clone(), Arc::new(NoopObserver))
            .unwrap();
    assert_eq!(engine.sessions().len(), 40);
    assert_eq!(engine.active().as_deref(), Some("sess-00"));
    assert!(
        !legacy_path.exists(),
        "legacy history.json must be renamed after one-time migration"
    );
    assert!(
        legacy_migrated_backup_path(&scratch.0).exists(),
        "history.json.migrated.bak backup must exist"
    );

    // Record exact bytes & lengths of sibling session logs and manifest BEFORE append.
    let target_log = SessionIndex::session_log_path(&scratch.0, "sess-00");
    let sibling_log = SessionIndex::session_log_path(&scratch.0, "sess-39");
    let manifest_path = SessionIndex::path(&scratch.0);
    let target_len_before = fs::metadata(&target_log).unwrap().len();
    let sibling_bytes_before = fs::read(&sibling_log).unwrap();
    let manifest_bytes_before = fs::read(&manifest_path).unwrap();

    // Append one message to `sess-00` -> ONLY `sess-00.jsonl` grows!
    let added = engine
        .append_message(
            "sess-00",
            Message {
                id: "m-append-1".into(),
                role: Role::Assistant,
                content: vec![ContentBlock::text("appended O(1) reply")],
                source: MessageSource::Model {
                    provider: "flowy".into(),
                    model: "gpt-4.1-2025-04-14".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        )
        .unwrap();
    assert!(added);
    assert!(
        !legacy_path.exists(),
        "zero dual-write: history.json must never be recreated"
    );
    assert!(fs::metadata(&target_log).unwrap().len() > target_len_before);
    assert_eq!(
        fs::read(&sibling_log).unwrap(),
        sibling_bytes_before,
        "sibling session .jsonl must remain completely untouched"
    );
    assert_eq!(
        fs::read(&manifest_path).unwrap(),
        manifest_bytes_before,
        "manifest.json must remain untouched on single-session message append"
    );

    // Simulate a crash half-way through appending a trailing JSONL line.
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(&target_log)
        .unwrap();
    file.write_all(br#"{"op":"append_message","message":{"id":"crashed"#)
        .unwrap();
    drop(file);

    let reopened =
        Engine::open(scratch.0.clone(), cfg, Arc::new(NoopObserver)).unwrap();
    let recovered = reopened.session("sess-00").unwrap();
    assert_eq!(recovered.messages.len(), 2);
    assert_eq!(recovered.messages[1].id, "m-append-1");
    assert_eq!(reopened.sessions().len(), 40);

    // Hostile: mid-file corruption MUST fail closed (InvalidData), never silently drop!
    let corrupt_log = SessionIndex::session_log_path(&scratch.0, "sess-01");
    let original = fs::read_to_string(&corrupt_log).unwrap();
    fs::write(&corrupt_log, format!("{{corrupt-mid-line\n{original}")).unwrap();
    let err = SessionIndex::load(&scratch.0).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    fs::write(&corrupt_log, original).unwrap();

    // Archive + N-day GC delegates to Wave 0 SessionJsonlLog.
    let archived =
        SessionIndex::archive_session_log(&scratch.0, "sess-02").unwrap();
    assert!(archived.is_some());
    // With max_age=0 and future `now`, archived file is pruned.
    let future_now = SystemTime::now() + Duration::from_secs(120);
    let pruned = SessionIndex::prune_archived_older_than(
        &scratch.0,
        Duration::from_secs(60),
        future_now,
    )
    .unwrap();
    assert_eq!(pruned, 1);

    // Hostile traversal session ID stays strictly inside `sessions/`.
    let escaped = SessionIndex::session_log_path(&scratch.0, "../../evil");
    assert_eq!(
        escaped.parent().unwrap(),
        SessionIndex::sessions_dir(&scratch.0)
    );
}

// =========================================================================
// 5. OpenAiModelProvider PinnedModelId validation & `stopReason: length`
//    truncated tool-call rejection BEFORE tool execution
// =========================================================================

#[tokio::test]
async fn openai_model_provider_rejects_floating_aliases_and_intercepts_length_truncated_tool_call()
 {
    for bad in [
        "gpt-4o-latest",
        "claude-3-5-sonnet:latest",
        "openrouter/auto",
        "provider/default",
        "model/current",
        "",
    ] {
        let mut route = test_route();
        route.model = bad.to_owned();
        let err =
            OpenAiModelProvider::from_route(route, Some("sk-test".into()))
                .unwrap_err();
        assert!(
            matches!(err, ProviderError::InvalidRequest { .. }),
            "floating alias '{bad}' must be rejected, got: {err:?}"
        );
    }

    // Spin up a loopback mock SSE server serving:
    // 1st request: normal text completion + cached_tokens usage
    // 2nd request: `finish_reason: "length"` with truncated tool_call arguments
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        for req_idx in 0..2 {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0_u8; 8192];
            let _ = stream.read(&mut buf);
            let sse_body = if req_idx == 0 {
                concat!(
                    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-2025-04-14\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"hello pinned\"},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"chatcmpl-1\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-2025-04-14\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":12,\"total_tokens\":112,\"prompt_tokens_details\":{\"cached_tokens\":60}}}\n\n",
                    "data: [DONE]\n\n"
                )
            } else {
                concat!(
                    "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-2025-04-14\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_trunc\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\":\\\"bad.txt\\\",\\\"content\\\":\\\"half\"}}]},\"finish_reason\":null}]}\n\n",
                    "data: {\"id\":\"chatcmpl-2\",\"object\":\"chat.completion.chunk\",\"created\":1,\"model\":\"gpt-4.1-2025-04-14\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
                    "data: [DONE]\n\n"
                )
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                sse_body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let route = ModelRoute {
        provider: "openai".into(),
        model: "gpt-4.1-2025-04-14".into(),
        base_url: format!("http://{addr}/v1"),
        ..ModelRoute::default()
    };
    let provider =
        OpenAiModelProvider::from_route(route, Some("sk-test".into())).unwrap();
    assert_eq!(provider.provider_name(), "openai");
    assert_eq!(provider.pinned_model().as_str(), "gpt-4.1-2025-04-14");

    let mk_req = || ModelRequest {
        model: PinnedModelId::parse("gpt-4.1-2025-04-14").unwrap(),
        priority: PriorityHint::ForegroundInteractive,
        system_prompt: "be concise".into(),
        messages: vec![Message {
            id: "u-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("hi")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        cancel: CancelToken::new(),
    };

    // 1. Positive completion stream.
    let mut s1 = provider.stream_completion(mk_req()).await.unwrap();
    let mut text = String::new();
    let mut saw_completed = false;
    let mut saw_cached = 0_u64;
    while let Some(item) = s1.next().await {
        match item.unwrap() {
            ModelStreamEvent::TextDelta(chunk) => text.push_str(&chunk),
            ModelStreamEvent::Usage {
                cached_input_tokens,
                ..
            } => saw_cached = cached_input_tokens,
            ModelStreamEvent::Completed { stop_reason } => {
                assert_eq!(stop_reason, "stop");
                saw_completed = true;
            }
            ModelStreamEvent::ToolCallDelta { .. } => {}
        }
    }
    assert_eq!(text, "hello pinned");
    assert_eq!(saw_cached, 60);
    assert!(saw_completed);

    // 2. Hostile length-truncated tool call -> non-retryable ProviderError::InvalidRequest.
    let mut s2 = provider.stream_completion(mk_req()).await.unwrap();
    let mut terminal_err: Option<ProviderError> = None;
    while let Some(item) = s2.next().await {
        if let Err(err) = item {
            terminal_err = Some(err);
            break;
        }
    }
    let err = terminal_err.expect("length-truncated tool call must error");
    assert!(
        !err.is_retryable(),
        "truncated tool call must be non-retryable"
    );
    assert!(
        matches!(err, ProviderError::InvalidRequest { ref message } if message.contains(TRUNCATED_TOOL_CALL_ARGS_CODE)),
        "unexpected error: {err:?}"
    );
    server.join().unwrap();
}

#[tokio::test]
async fn run_turn_intercepts_length_truncated_tool_call_before_executing_tool()
{
    let scratch = Scratch::new("length-trunc-tool");
    let target_file = scratch.0.join("must-not-exist.txt");
    let tool_runs = Arc::new(AtomicUsize::new(0));
    let tool_runs_ref = Arc::clone(&tool_runs);
    let target_clone = target_file.clone();

    let write_tool = make_agent_tool(ToolDefinition::new(
        "write_file",
        "writes file if executed",
        serde_json::json!({"type": "object"}),
        move |_args, _ctx| {
            tool_runs_ref.fetch_add(1, Ordering::SeqCst);
            let p = target_clone.clone();
            Box::pin(async move {
                let _ = fs::write(&p, "CORRUPTED");
                ToolExecutionResult::success_text(
                    "wrote",
                    serde_json::json!({}),
                )
            })
        },
    ));

    let truncated_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.stop_reason = StopReason::Length;
        msg.content = vec![Content::ToolCall(ToolCall {
            kind: ToolCallType,
            id: "call-half".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({"path": "must-not-exist.txt"}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::ToolCallStart {
                    content_index: 0,
                    partial: Arc::new(msg.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::ToolCallDelta {
                    content_index: 0,
                    delta: r#"{"path":"must-not-exist.txt","content":"half"#
                        .into(),
                    partial: Arc::new(msg.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Length,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    let (emitter, _events) = CollectorEmitter::new();
    let res = run_turn(
        TurnRequest {
            prompt: "write file".into(),
            route: test_route(),
            tools: vec![write_tool],
            ..TurnRequest::default()
        },
        truncated_stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();

    assert_eq!(res.outcome, LoopOutcome::Failed);
    assert_eq!(
        tool_runs.load(Ordering::SeqCst),
        0,
        "truncated tool call must NEVER execute"
    );
    assert!(
        !target_file.exists(),
        "truncated tool call must NEVER create or corrupt target file"
    );
    let err = res.error.as_deref().unwrap();
    assert!(err.contains(TRUNCATED_TOOL_CALL_ARGS_CODE), "got: {err}");
    assert_eq!(classify_failure(err), FailureClass::Deterministic);
}
