//! Plan W1B acceptance & hostile regression tests:
//! - Scaled args-only cycle guard (8 identical / 5 all-error / 4 A-B-A-B / 12 zero-commit stall + neutral error non-reset)
//! - Side-effect retry red line (write / WAL intent / irreversible / timeout -> 0 retries `needs_verification`; read-only 502 AIMD backoff; `Retry-After > 10s` stop)
//! - Dual-breakpoint prompt cache fence (5-turn identical tool-definition hash & Breakpoint #1 invariance + `ContextLimitExceeded` zero-rollback written-file preservation)
//! - Per-session JSONL store & one-time legacy `history.json` migration, crash tail recovery, archive GC, O(1) single-session append
//! - `OpenAiModelProvider` (`ModelProvider`) `PinnedModelId` enforcement & `stopReason == "length"` truncated tool-call interception

#![expect(
    clippy::unwrap_used,
    reason = "integration test helpers outside #[test]"
)]

use std::collections::HashSet;
use std::fs;
use std::io::Write;
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use flowy_agent_core::engine::{Engine, EngineConfig, TurnObserver};
use flowy_agent_core::invocation_telemetry::InvocationTelemetryStatus;
use flowy_agent_core::loop_runner::{
    CoreSkillRef, CycleGuard, CycleGuardThresholds, CycleTrip,
    IncompleteStopReason, LoopOutcome, ModelRoute, PreToolDecision,
    PromptCacheFence, RetryBoundaryContext, RetryBoundaryController,
    RetryDecision, RetryErrorKind, RetryRedLine, ToolEffectClass,
    ToolOutcomeClass, TurnRequest, args_only_call_signature,
    classify_tool_outcome, run_turn, stable_truncate_chars,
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
    adapt_assistant_event_stream, parse_retry_after_ms,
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
                project_session_id: None,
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

fn emit_completed(
    model_id: String,
) -> rpi_ai::event_stream::AssistantMessageEventStream {
    let mut msg = AssistantMessage::empty(
        Api::Other("test".into()),
        "flowy",
        model_id,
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

#[tokio::test]
async fn cycle_guard_allows_committed_edits_between_word_counts() {
    let turns = Arc::new(AtomicUsize::new(0));
    let index = turns.clone();
    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let idx = index.fetch_add(1, Ordering::SeqCst);
        if idx < 12 {
            let (tool, args) = if idx.is_multiple_of(2) {
                (
                    "edit_file",
                    serde_json::json!({"path":"chapter.md","edit":idx}),
                )
            } else {
                (
                    "powershell",
                    serde_json::json!({"command":"measure chapter.md"}),
                )
            };
            emit_tool_call_msg(
                model.id.clone(),
                format!("count-{idx}"),
                tool,
                args,
                Usage::zero(),
            )
        } else {
            emit_completed(model.id.clone())
        }
    });
    let wal = Arc::new(AtomicU64::new(0));
    let edits = wal.clone();
    let counts = wal.clone();
    let edit = make_agent_tool(ToolDefinition::new(
        "edit_file",
        "edit chapter",
        serde_json::json!({"type":"object"}),
        move |_, _| {
            edits.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                ToolExecutionResult::success_text(
                    "edited",
                    serde_json::json!({}),
                )
            })
        },
    ));
    let check = make_agent_tool(ToolDefinition::new(
        "powershell",
        "count words",
        serde_json::json!({"type":"object"}),
        move |_, _| {
            let count = [2637, 2579, 2556, 2549, 2541, 2527]
                [usize::try_from(counts.load(Ordering::SeqCst)).unwrap() - 1];
            Box::pin(async move {
                ToolExecutionResult::success_value(serde_json::json!({
                    "status":"OK","exit_code":0,"stdout":count.to_string(),"changed_files":[]
                }))
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            prompt: "edit and verify".into(),
            route: test_route(),
            tools: vec![edit, check],
            max_turns: Some(24),
            committed_wal_seq: Some(Arc::new(move || {
                wal.load(Ordering::SeqCst)
            })),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert_eq!(result.outcome, LoopOutcome::Completed, "{:?}", result.error);
    assert_eq!(turns.load(Ordering::SeqCst), 13);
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
async fn cycle_guard_counts_duplicate_pages_after_fourteen_distinct_reads() {
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&calls);
    let stream = rpi_agent::stream_fn(move |model, _, _| {
        let page = counter.fetch_add(1, Ordering::SeqCst);
        emit_tool_call_msg(
            model.id.clone(),
            format!("read-{page}"),
            "read_file",
            serde_json::json!({"page": page}),
            Usage::zero(),
        )
    });
    let tool = make_agent_tool(ToolDefinition::new(
        "read_file",
        "Returns the last page repeatedly after EOF",
        serde_json::json!({"type": "object"}),
        |args, _ctx| {
            Box::pin(async move {
                let page = args.arguments["page"].as_u64().unwrap().min(13);
                ToolExecutionResult::success_text(
                    format!("page {page}"),
                    serde_json::json!({}),
                )
            })
        },
    ));
    let (emitter, _events) = CollectorEmitter::new();
    let result = run_turn(
        TurnRequest {
            prompt: "read pages".into(),
            route: test_route(),
            tools: vec![tool],
            max_turns: Some(30),
            committed_wal_seq: Some(Arc::new(|| 0)),
            ..TurnRequest::default()
        },
        stream,
        Arc::new(emitter),
    )
    .await
    .unwrap();
    assert!(result.error.unwrap().contains("zero-commit stall"));
    assert_eq!(calls.load(Ordering::SeqCst), 14 + 12);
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
            emit_completed(model.id.clone())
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
    let seen_systems = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_first_user = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_last_user = Arc::new(Mutex::new(Vec::<String>::new()));
    let hashes_ref = Arc::clone(&seen_hashes);
    let order_ref = Arc::clone(&seen_order);
    let systems_ref = Arc::clone(&seen_systems);
    let first_ref = Arc::clone(&seen_first_user);
    let last_ref = Arc::clone(&seen_last_user);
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
        systems_ref
            .lock()
            .unwrap()
            .push(ctx.system_prompt.clone().unwrap_or_default());
        let extract_user_text = |m: &rpi_ai::types::Message| match m {
            rpi_ai::types::Message::User(u) => match &u.content {
                rpi_ai::types::UserContent::Text(t) => t.clone(),
                rpi_ai::types::UserContent::Blocks(_) => String::new(),
            },
            _ => String::new(),
        };
        if let Some(first) = ctx.messages.first() {
            first_ref.lock().unwrap().push(extract_user_text(first));
        }
        if let Some(last) = ctx.messages.last() {
            last_ref.lock().unwrap().push(extract_user_text(last));
        }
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

    // Floating skill versions (bare AND suffixed) must be rejected.
    for bad_ver in [
        "latest",
        "1.0-latest",
        "v2:auto",
        "2.0_current",
        "1.0@default",
    ] {
        assert!(
            PromptCacheFence::freeze(
                "system",
                &tools,
                &[CoreSkillRef {
                    skill_id: "bad-skill".into(),
                    version: bad_ver.into(),
                    content: "x".into(),
                }]
            )
            .is_err(),
            "floating version '{bad_ver}' must be rejected"
        );
    }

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
    let systems = seen_systems.lock().unwrap().clone();
    assert_eq!(systems.len(), 5);
    assert!(
        systems.iter().all(|s| s == &systems[0]),
        "outbound L0 system prompt must stay byte-identical across turns"
    );
    assert!(
        systems[0].contains("base system prompt")
            && systems[0].contains("[PinnedCoreSkills]")
            && systems[0].contains("core-workflow@1.4.0")
            && systems[0].contains("Always cite verified files."),
        "outbound system_prompt must carry pinned core_skills before Breakpoint #1: {:?}",
        systems[0]
    );
    let first_users = seen_first_user.lock().unwrap().clone();
    assert!(
        first_users.iter().all(|u| u == "run 5 turns"),
        "first user message must NOT be polluted with dynamic_context_tail: {first_users:?}"
    );
    let last_users = seen_last_user.lock().unwrap().clone();
    assert!(
        last_users.iter().all(|u| u == "[DynamicTail] cwd=/work"),
        "dynamic_context_tail must land strictly at the tail AFTER Breakpoint #2: {last_users:?}"
    );
    assert_eq!(
        res.messages[0].text(),
        "run 5 turns",
        "persisted history's first user message must remain unpolluted"
    );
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
        classify_failure(err),
        FailureClass::Deterministic,
        "context_limit_exceeded must classify as deterministic non-retryable"
    );
    assert_eq!(
        classify_failure("context_limit_exceeded: 210k > 200k"),
        FailureClass::Deterministic
    );
    assert_eq!(
        classify_failure("context window exceeded"),
        FailureClass::Deterministic
    );
    assert_eq!(
        classify_failure("prompt is too long"),
        FailureClass::Deterministic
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
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    };
    let engine =
        Engine::open(scratch.0.clone(), cfg.clone(), Arc::new(NoopObserver))
            .unwrap();
    assert_eq!(engine.sessions().len(), 40);
    assert_eq!(engine.active().as_deref(), Some("sess-00"));
    assert!(
        !flowy_core::fs::exists(&legacy_path).unwrap_or(false),
        "legacy history.json must be renamed after one-time migration"
    );
    assert!(
        flowy_core::fs::exists(legacy_migrated_backup_path(&scratch.0))
            .unwrap_or(false),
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
        !flowy_core::fs::exists(&legacy_path).unwrap_or(false),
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
            flowy_net::test_support::drain_request(&stream)
                .expect("read complete test request");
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
        !flowy_core::fs::exists(&target_file).unwrap_or(false),
        "truncated tool call must NEVER create or corrupt target file"
    );
    let err = res.error.as_deref().unwrap();
    assert!(err.contains(TRUNCATED_TOOL_CALL_ARGS_CODE), "got: {err}");
    assert_eq!(classify_failure(err), FailureClass::Deterministic);
}

// =========================================================================
// 6. L2 Hostile Regression Tests (Findings #1-#8 + quarantine_corrupt_storage)
// =========================================================================

#[test]
fn retry_boundary_handles_overflow_http_504_and_text_429_retry_after() {
    let clock = Arc::new(FakeMonotonicClock::new(1_000));
    let clock_handle = Arc::clone(&clock);
    let clock_trait: Arc<dyn MonotonicClock> = clock_handle;
    let mut ctrl = RetryBoundaryController::new(clock_trait);

    // 1. prior_retries == u32::MAX must saturate cleanly without overflow/panic.
    let overflow_non_retry = ctrl.evaluate(
        &RetryBoundaryContext::read_only(),
        &RetryErrorKind::NonRetryable {
            message: "bad request".into(),
        },
        u32::MAX,
    );
    assert!(matches!(
        overflow_non_retry,
        RetryDecision::StopNoRetry {
            attempts: u32::MAX,
            ..
        }
    ));
    let overflow_budget = ctrl.evaluate(
        &RetryBoundaryContext::read_only(),
        &RetryErrorKind::TransientUpstream {
            status_code: Some(502),
            message: "502".into(),
        },
        u32::MAX,
    );
    assert!(matches!(
        overflow_budget,
        RetryDecision::StopNoRetry {
            attempts: u32::MAX,
            ..
        }
    ));

    // 2. HTTP 504 (both structured status_code and text-only) must classify as Timeout -> NeedsVerification.
    let http_504 =
        RetryErrorKind::from_http_error(Some(504), None, "Gateway issue");
    assert!(matches!(http_504, RetryErrorKind::Timeout { .. }));
    assert!(matches!(
        ctrl.evaluate(&RetryBoundaryContext::read_only(), &http_504, 0),
        RetryDecision::NeedsVerification {
            red_line: RetryRedLine::Timeout,
            ..
        }
    ));
    let provider_504 = RetryErrorKind::from_provider_error(
        &ProviderError::TransientUpstream {
            status_code: Some(504),
            message: "upstream 504".into(),
        },
    );
    assert!(matches!(provider_504, RetryErrorKind::Timeout { .. }));

    // 3. Text-only HTTP 429 (status_code == None) must still extract retry_after and enforce 10s ceiling.
    let text_429 = RetryErrorKind::from_http_error(
        None,
        None,
        "HTTP 429 retry_after=15, note: try later",
    );
    assert!(matches!(
        text_429,
        RetryErrorKind::RateLimited {
            retry_after: Some(d),
            ..
        } if d == Duration::from_secs(15)
    ));
    assert!(matches!(
        ctrl.evaluate(&RetryBoundaryContext::read_only(), &text_429, 0),
        RetryDecision::StopForUser {
            retry_after,
            ..
        } if retry_after == Duration::from_secs(15)
    ));
}

#[tokio::test]
async fn run_turn_live_retry_boundary_retries_502_escalates_timeout_and_honors_cancel()
 {
    // 1. Live run_turn retries read-only HTTP 502 twice and completes cleanly.
    let calls_502 = Arc::new(AtomicUsize::new(0));
    let calls_502_ref = Arc::clone(&calls_502);
    let stream_502 = rpi_agent::stream_fn(move |model, _, _| {
        let idx = calls_502_ref.fetch_add(1, Ordering::SeqCst);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model_id,
                0,
            );
            if idx < 2 {
                msg.stop_reason = StopReason::Error;
                msg.error_message = Some("HTTP 502 Bad Gateway".into());
                producer
                    .push(AssistantMessageEvent::Error {
                        reason: ErrorReason::Error,
                        error: msg,
                    })
                    .await;
            } else {
                msg.stop_reason = StopReason::Stop;
                msg.content = vec![Content::text("recovered after 502")];
                producer
                    .push(AssistantMessageEvent::Done {
                        reason: DoneReason::Stop,
                        message: msg,
                    })
                    .await;
            }
        });
        consumer
    });
    let (e1, _) = CollectorEmitter::new();
    let res_502 = run_turn(
        TurnRequest {
            prompt: "ping".into(),
            route: test_route(),
            retry_boundary: Some(
                RetryBoundaryController::default()
                    .with_base_delay(Duration::from_millis(5))
                    .with_max_retries(3),
            ),
            ..TurnRequest::default()
        },
        stream_502,
        Arc::new(e1),
    )
    .await
    .unwrap();
    assert_eq!(res_502.outcome, LoopOutcome::Completed);
    assert_eq!(calls_502.load(Ordering::SeqCst), 3);

    // 2. Live run_turn on HTTP 504 / timeout -> 0 retries and IncompleteStopReason::NeedsVerification.
    let calls_504 = Arc::new(AtomicUsize::new(0));
    let calls_504_ref = Arc::clone(&calls_504);
    let stream_504 = rpi_agent::stream_fn(move |model, _, _| {
        calls_504_ref.fetch_add(1, Ordering::SeqCst);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model_id,
                0,
            );
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some("HTTP 504 Gateway Timeout".into());
            producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: msg,
                })
                .await;
        });
        consumer
    });
    let (e2, _) = CollectorEmitter::new();
    let res_504 = run_turn(
        TurnRequest {
            prompt: "ping timeout".into(),
            route: test_route(),
            retry_boundary: Some(
                RetryBoundaryController::default()
                    .with_base_delay(Duration::from_millis(5)),
            ),
            ..TurnRequest::default()
        },
        stream_504,
        Arc::new(e2),
    )
    .await
    .unwrap();
    assert_eq!(
        calls_504.load(Ordering::SeqCst),
        1,
        "504 timeout must have 0 auto-retries"
    );
    assert_eq!(res_504.outcome, LoopOutcome::Failed);
    assert!(matches!(
        res_504.incomplete,
        Some(IncompleteStopReason::NeedsVerification { .. })
    ));

    // 3. CancelToken fired during retry backoff sleep aborts promptly without waiting full delay.
    let cancel = CancelToken::new();
    let cancel_trigger = cancel.clone();
    let calls_cancel = Arc::new(AtomicUsize::new(0));
    let calls_cancel_ref = Arc::clone(&calls_cancel);
    let stream_cancel = rpi_agent::stream_fn(move |model, _, _| {
        calls_cancel_ref.fetch_add(1, Ordering::SeqCst);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model_id,
                0,
            );
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some("HTTP 502 Bad Gateway".into());
            producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: msg,
                })
                .await;
        });
        consumer
    });
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        cancel_trigger.cancel();
    });
    let started = std::time::Instant::now();
    let (e3, _) = CollectorEmitter::new();
    let res_cancel = run_turn(
        TurnRequest {
            prompt: "cancel during retry".into(),
            route: test_route(),
            signal: cancel,
            retry_boundary: Some(
                RetryBoundaryController::default()
                    .with_base_delay(Duration::from_secs(5)),
            ),
            ..TurnRequest::default()
        },
        stream_cancel,
        Arc::new(e3),
    )
    .await
    .unwrap();
    assert_eq!(res_cancel.outcome, LoopOutcome::Aborted);
    assert_eq!(calls_cancel.load(Ordering::SeqCst), 1);
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "cancellation during backoff wait must abort immediately, took {:?}",
        started.elapsed()
    );
}

#[test]
fn legacy_migration_recovers_from_0_byte_and_half_written_jsonl() {
    let scratch = Scratch::new("legacy-crash-recovery");
    let sessions_dir = SessionIndex::sessions_dir(&scratch.0);
    fs::create_dir_all(&sessions_dir).unwrap();
    let legacy = serde_json::json!({
        "schema_version": 1,
        "min_reader_version": 1,
        "active": "zero-byte",
        "sessions": [
            {
                "id": "zero-byte",
                "title": "Zero Byte Recovery",
                "updated_at": 100,
                "messages": [{
                    "id": "m-zero",
                    "role": "user",
                    "content": [{"type": "text", "text": "recovered zero"}],
                    "source": {"kind": "user"}
                }]
            },
            {
                "id": "half-written",
                "title": "Half Written Recovery",
                "updated_at": 200,
                "messages": [{
                    "id": "m-half",
                    "role": "user",
                    "content": [{"type": "text", "text": "recovered half"}],
                    "source": {"kind": "user"}
                }]
            }
        ]
    });
    fs::write(
        SessionIndex::legacy_history_path(&scratch.0),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    // Simulate a prior crash leaving a 0-byte file and a half-written truncated line while history.json is still present.
    fs::write(SessionIndex::session_log_path(&scratch.0, "zero-byte"), b"")
        .unwrap();
    fs::write(
        SessionIndex::session_log_path(&scratch.0, "half-written"),
        br#"{"op":"snapshot","record":{"id":"half-written""#,
    )
    .unwrap();

    let loaded = SessionIndex::load(&scratch.0)
        .expect("migration must heal partial files");
    assert_eq!(loaded.sessions.len(), 2);
    assert_eq!(
        loaded.get("zero-byte").unwrap().messages[0].text(),
        "recovered zero"
    );
    assert_eq!(
        loaded.get("half-written").unwrap().messages[0].text(),
        "recovered half"
    );
    assert!(
        !flowy_core::fs::exists(SessionIndex::legacy_history_path(&scratch.0))
            .unwrap_or(false)
    );
    assert!(flowy_core::fs::is_file(legacy_migrated_backup_path(
        &scratch.0
    )));
}

#[test]
fn engine_incremental_delta_prevents_quadratic_growth_and_wires_archive_gc_and_quarantine()
 {
    let scratch = Scratch::new("delta-linear-archive-quarantine");
    let cfg = EngineConfig {
        system: "sys".into(),
        route: test_route(),
        api_key: Some("k".into()),
        registry: ToolRegistry::new(),
        cwd: None,
        todos: None,
        pre_tool_hook: None,
        delivery_committer: None,
        work_contract: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    };
    let engine =
        Engine::open(scratch.0.clone(), cfg, Arc::new(NoopObserver)).unwrap();
    engine.create_session("linear-sess".into(), 1).unwrap();
    engine.create_session("healthy-sibling".into(), 2).unwrap();

    // Append 25 messages of 1 KiB each + 25 metadata updates: O(T) growth, NOT O(T^2)!
    let payload = "x".repeat(1024);
    for i in 0..25_u64 {
        engine
            .append_message(
                "linear-sess",
                Message {
                    id: format!("m-{i}"),
                    role: Role::User,
                    content: vec![ContentBlock::Text {
                        text: format!("{i}:{payload}"),
                    }],
                    source: MessageSource::User,
                    display_text: None,
                    turn_id: Some(format!("t-{i}")),
                    dispatch_receipt_id: None,
                    submission: None,
                },
            )
            .unwrap();
        engine
            .set_session_title("linear-sess", format!("Title {i}"), true)
            .unwrap();
    }
    let log_path = SessionIndex::session_log_path(&scratch.0, "linear-sess");
    let bytes = fs::metadata(&log_path).unwrap().len();
    assert!(
        bytes < 90_000,
        "25x 1KiB turns + 25 title patches must stay O(T) (<90 KiB), got {bytes} bytes"
    );

    // Archive wires physical move to sessions/archive/ and unarchive restores it.
    engine.set_session_archived("linear-sess", true).unwrap();
    let archived_path =
        SessionIndex::archived_session_log_path(&scratch.0, "linear-sess");
    assert!(flowy_core::fs::is_file(&archived_path));
    assert!(!flowy_core::fs::exists(&log_path).unwrap_or(false));
    let reopened_archived = SessionIndex::load(&scratch.0).unwrap();
    let rec = reopened_archived.get("linear-sess").unwrap();
    assert!(rec.archived);
    assert_eq!(rec.title, "Title 24");
    assert_eq!(rec.messages.len(), 25);

    engine.set_session_archived("linear-sess", false).unwrap();
    assert!(flowy_core::fs::is_file(&log_path));
    assert!(!flowy_core::fs::exists(&archived_path).unwrap_or(false));

    // Corrupt one session JSONL mid-file + corrupt manifest -> quarantine isolates corrupt files and keeps healthy sibling!
    fs::write(
        &log_path,
        b"{\"op\":\"not_valid_json_mid_line\"\n{\"op\":\"append_message\",\"message\":{}}\n",
    )
    .unwrap();
    fs::write(SessionIndex::path(&scratch.0), b"{broken_manifest").unwrap();
    assert!(SessionIndex::load(&scratch.0).is_err());

    SessionIndex::quarantine_corrupt_storage(&scratch.0).unwrap();
    let healed = SessionIndex::load(&scratch.0)
        .expect("load must succeed after quarantining corrupt storage");
    assert!(
        healed.get("healthy-sibling").is_some(),
        "healthy sibling session must survive quarantine untouched"
    );
    assert!(healed.get("linear-sess").is_none());
}

#[test]
fn session_log_filenames_avoid_case_and_sid_prefix_collisions() {
    let scratch = Scratch::new("filename-collisions");
    let upper = SessionIndex::session_log_path(&scratch.0, "SessionA");
    let lower = SessionIndex::session_log_path(&scratch.0, "sessiona");
    let sid_prefixed = SessionIndex::session_log_path(&scratch.0, "sid-abc");

    assert_ne!(
        upper
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase(),
        lower
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase(),
        "uppercase vs lowercase session IDs must never collide on case-insensitive filesystems"
    );
    assert_eq!(lower.file_name().unwrap(), "sessiona.jsonl");
    assert!(
        upper
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("sid-")
    );
    assert_ne!(
        sid_prefixed.file_name().unwrap(),
        "sid-abc.jsonl",
        "sid-* session IDs must hash instead of colliding with hashed filenames"
    );

    let mut idx = SessionIndex::default();
    idx.upsert(SessionRecord {
        id: "SessionA".into(),
        title: "Upper".into(),
        updated_at: 10,
        ..SessionRecord::default()
    });
    idx.upsert(SessionRecord {
        id: "sessiona".into(),
        title: "Lower".into(),
        updated_at: 20,
        ..SessionRecord::default()
    });
    idx.upsert(SessionRecord {
        id: "sid-abc".into(),
        title: "SidPrefixed".into(),
        updated_at: 30,
        ..SessionRecord::default()
    });
    idx.save(&scratch.0).unwrap();
    let reloaded = SessionIndex::load(&scratch.0).unwrap();
    assert_eq!(reloaded.get("SessionA").unwrap().title, "Upper");
    assert_eq!(reloaded.get("sessiona").unwrap().title, "Lower");
    assert_eq!(reloaded.get("sid-abc").unwrap().title, "SidPrefixed");
}

#[tokio::test]
async fn openai_provider_stream_eof_parse_retry_after_and_engine_truncation_telemetry()
 {
    // 1. Premature EOF without terminal Done/Error yields explicit TransientUpstream error.
    let (mut producer, consumer) =
        rpi_ai::event_stream::create_assistant_message_event_stream();
    tokio::spawn(async move {
        let partial = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            "gpt-4o-2024-11-20",
            0,
        );
        let _ = producer
            .push(AssistantMessageEvent::TextDelta {
                content_index: 0,
                delta: "half".into(),
                partial: Arc::new(partial),
            })
            .await;
        drop(producer);
    });
    let mut adapted =
        adapt_assistant_event_stream(consumer, CancelToken::new());
    let first = adapted.next().await.unwrap().unwrap();
    assert!(matches!(first, ModelStreamEvent::TextDelta(ref s) if s == "half"));
    let second = adapted.next().await.unwrap();
    assert!(
        matches!(
            second,
            Err(ProviderError::TransientUpstream {
                status_code: None,
                ..
            })
        ),
        "premature EOF without Done/Error must yield TransientUpstream, got: {second:?}"
    );
    assert!(adapted.next().await.is_none());

    // 2. Cancelled EOF yields ProviderError::Cancelled.
    let cancel = CancelToken::new();
    let (_p2, c2) =
        rpi_ai::event_stream::create_assistant_message_event_stream();
    cancel.cancel();
    let mut adapted_cancel = adapt_assistant_event_stream(c2, cancel);
    assert!(matches!(
        adapted_cancel.next().await,
        Some(Err(ProviderError::Cancelled))
    ));

    // 3. parse_retry_after_ms handles = before :, quotes, and retry_after_ms directly in ms.
    assert_eq!(
        parse_retry_after_ms("HTTP 429 retry_after=15, note: try later"),
        Some(15_000)
    );
    assert_eq!(parse_retry_after_ms(r#"Retry-After: "12""#), Some(12_000));
    assert_eq!(
        parse_retry_after_ms(
            r#"{"error":"rate_limited","retry_after_ms": 1500}"#
        ),
        Some(1_500)
    );
    assert_eq!(parse_retry_after_ms("retry-after-ms=\"2500\""), Some(2_500));
    assert_eq!(parse_retry_after_ms("retry_after foo: 99"), None);

    // 4. Engine wraps guard_truncated_tool_calls BEFORE instrument_stream_fn so telemetry records Error.
    let scratch = Scratch::new("trunc-telemetry");
    let cfg = EngineConfig {
        system: "sys".into(),
        route: test_route(),
        api_key: Some("k".into()),
        registry: ToolRegistry::new(),
        cwd: None,
        todos: None,
        pre_tool_hook: None,
        delivery_committer: None,
        work_contract: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
    };
    let engine =
        Engine::open(scratch.0.clone(), cfg, Arc::new(NoopObserver)).unwrap();
    engine.create_session("s-trunc-tel".into(), 1).unwrap();
    let trunc_stream = rpi_agent::stream_fn(|model, _, _| {
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.stop_reason = StopReason::Length;
        msg.content = vec![Content::ToolCall(ToolCall {
            kind: ToolCallType,
            id: "c-half".into(),
            name: "write_file".into(),
            arguments: serde_json::json!({"path": "x.txt"}),
            thought_signature: None,
            namespace: None,
            recorded: None,
        })];
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let _ = producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Length,
                    message: msg,
                })
                .await;
        });
        consumer
    });
    let outcome = engine
        .run_with_stream("s-trunc-tel", "write", trunc_stream)
        .await
        .unwrap();
    assert_eq!(outcome, LoopOutcome::Failed);
    let rec = engine.session("s-trunc-tel").unwrap();
    assert_eq!(rec.telemetry.len(), 1);
    assert_eq!(
        rec.telemetry[0].status,
        InvocationTelemetryStatus::Error,
        "truncated tool call telemetry must record Error (not Ok/200)"
    );
}

#[test]
fn cycle_guard_preserves_positional_alignment_handles_overflow_and_anchors_neutral_codes()
 {
    // 1. max_turns = usize::MAX saturates without overflow/panic.
    let max_t = CycleGuardThresholds::for_max_turns(usize::MAX);
    assert!(max_t.identical_call_limit >= 2);
    assert!(max_t.zero_commit_stall_steps >= 3);

    // 2. Positional alignment: [call_a -> None, call_b -> Some(Neutral)] must count call_a and skip call_b.
    let mut guard = CycleGuard::with_thresholds(CycleGuardThresholds {
        max_turns: 30,
        identical_call_limit: 2,
        consecutive_all_error_limit: 5,
        alternating_cycle_rounds: 4,
        zero_commit_stall_steps: 12,
    });
    let calls = vec![
        ("probe_a".to_owned(), serde_json::json!({"k": 1})),
        ("probe_b".to_owned(), serde_json::json!({"k": 2})),
    ];
    let aligned = vec![None, Some(ToolOutcomeClass::Neutral)];
    assert!(guard.record_turn_aligned(&calls, &aligned, None).is_none());
    let trip = guard.record_turn_aligned(&calls, &aligned, None);
    assert!(
        matches!(
            trip,
            Some(CycleTrip::IdenticalCallLimit { ref tool_name, count: 2, .. }) if tool_name == "probe_a"
        ),
        "probe_a (missing result) must not inherit probe_b's Neutral slot; got: {trip:?}"
    );

    // 3. Anchored neutral codes reject substring spoofing inside arbitrary command output.
    assert_eq!(
        classify_tool_outcome(true, "USER_DENIED: user clicked reject"),
        ToolOutcomeClass::Neutral
    );
    assert_eq!(
        classify_tool_outcome(true, "Tool call blocked: USER_DENIED: declined"),
        ToolOutcomeClass::Neutral
    );
    assert_eq!(
        classify_tool_outcome(
            true,
            r#"{"code":"USER_DENIED","error":"declined"}"#
        ),
        ToolOutcomeClass::Neutral
    );
    assert_eq!(
        classify_tool_outcome(
            true,
            "exit 1: grep matched constant USER_DENIED in src/auth.rs"
        ),
        ToolOutcomeClass::Error,
        "embedded substring in command stdout must NOT spoof Neutral"
    );
    assert_eq!(
        classify_tool_outcome(
            true,
            "compiler failed: unexpected token CANCELLED: line 42"
        ),
        ToolOutcomeClass::Error
    );
}

#[tokio::test]
async fn run_turn_zero_retries_on_deterministic_and_unknown_provider_errors() {
    let cases = [
        "HTTP 402 Payment Required: insufficient_quota",
        "insufficient_quota: billing limit reached",
        "HTTP 500 Internal Server Error: data_inspection_failed",
        "model_not_found: gpt-999",
        "unexpected opaque provider fault xyz",
    ];
    for err_text in cases {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_ref = Arc::clone(&calls);
        let msg_text = err_text.to_owned();
        let stream = rpi_agent::stream_fn(move |model, _, _| {
            calls_ref.fetch_add(1, Ordering::SeqCst);
            let model_id = model.id.clone();
            let err_str = msg_text.clone();
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            tokio::spawn(async move {
                let mut msg = AssistantMessage::empty(
                    Api::Other("test".into()),
                    "flowy",
                    model_id,
                    0,
                );
                msg.stop_reason = StopReason::Error;
                msg.error_message = Some(err_str);
                let _ = producer
                    .push(AssistantMessageEvent::Error {
                        reason: ErrorReason::Error,
                        error: msg,
                    })
                    .await;
            });
            consumer
        });
        let (emitter, _) = CollectorEmitter::new();
        let res = run_turn(
            TurnRequest {
                prompt: "probe".into(),
                route: test_route(),
                retry_boundary: Some(
                    RetryBoundaryController::default()
                        .with_base_delay(Duration::from_millis(5))
                        .with_max_retries(3),
                ),
                ..TurnRequest::default()
            },
            stream,
            Arc::new(emitter),
        )
        .await
        .unwrap();
        assert_eq!(res.outcome, LoopOutcome::Failed, "case: {err_text}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "deterministic/unknown provider error must perform 0 auto-retries: {err_text}"
        );
    }
}

#[test]
fn quarantine_corrupt_storage_isolates_corrupt_jsonl_while_preserving_future_schema_files()
 {
    let scratch = Scratch::new("quarantine-future-schema");
    let sessions_dir = SessionIndex::sessions_dir(&scratch.0);
    fs::create_dir_all(&sessions_dir).unwrap();

    // 1. Future-schema manifest.json, legacy history.json, and .jsonl must remain untouched.
    let future_manifest = SessionIndex::path(&scratch.0);
    let future_manifest_bytes =
        br#"{"schema_version":99,"min_reader_version":99,"active":null}"#;
    fs::write(&future_manifest, future_manifest_bytes).unwrap();

    let future_legacy = SessionIndex::legacy_history_path(&scratch.0);
    let future_legacy_bytes = br#"{"schema_version":99,"min_reader_version":99,"active":null,"sessions":[]}"#;
    fs::write(&future_legacy, future_legacy_bytes).unwrap();

    let future_jsonl = SessionIndex::session_log_path(&scratch.0, "future-s");
    let future_jsonl_bytes = br#"{"op":"snapshot","schema_version":99,"min_reader_version":99,"record":{"id":"future-s","updated_at":1}}
"#;
    fs::write(&future_jsonl, future_jsonl_bytes).unwrap();

    // 2. Truly corrupt mid-file .jsonl MUST be quarantined.
    let corrupt_jsonl = SessionIndex::session_log_path(&scratch.0, "corrupt-s");
    fs::write(
        &corrupt_jsonl,
        b"{\"op\":\"bad_json_line\"\n{\"op\":\"append_message\",\"message\":{}}\n",
    )
    .unwrap();

    SessionIndex::quarantine_corrupt_storage(&scratch.0).unwrap();

    assert!(
        !flowy_core::fs::exists(&corrupt_jsonl).unwrap_or(false),
        "corrupt mid-file .jsonl must be quarantined"
    );
    assert_eq!(
        fs::read(&future_manifest).unwrap(),
        future_manifest_bytes,
        "future-schema manifest.json must NOT be quarantined"
    );
    assert_eq!(
        fs::read(&future_legacy).unwrap(),
        future_legacy_bytes,
        "future-schema legacy history.json must NOT be quarantined"
    );
    assert_eq!(
        fs::read(&future_jsonl).unwrap(),
        future_jsonl_bytes,
        "future-schema .jsonl must NOT be quarantined"
    );
}

#[tokio::test]
async fn run_turn_default_none_retry_boundary_avoids_double_retry_on_503_and_escalates_504_timeout()
 {
    // 1. Default `retry_boundary: None` makes exactly 1 upstream call on HTTP 503
    //    and preserves original error text for outer durable backoff (`AcceptanceQueue`).
    let calls_503 = Arc::new(AtomicUsize::new(0));
    let calls_503_ref = Arc::clone(&calls_503);
    let stream_503 = rpi_agent::stream_fn(move |model, _, _| {
        calls_503_ref.fetch_add(1, Ordering::SeqCst);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model_id,
                0,
            );
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some(
                "HTTP 503: temporarily unavailable: rate limit (Retry-After=15)"
                    .into(),
            );
            let _ = producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: msg,
                })
                .await;
        });
        consumer
    });
    let (e1, _) = CollectorEmitter::new();
    let res_503 = run_turn(
        TurnRequest {
            prompt: "outer backoff".into(),
            route: test_route(),
            retry_boundary: None,
            ..TurnRequest::default()
        },
        stream_503,
        Arc::new(e1),
    )
    .await
    .unwrap();
    assert_eq!(res_503.outcome, LoopOutcome::Failed);
    assert_eq!(
        calls_503.load(Ordering::SeqCst),
        1,
        "retry_boundary: None must perform 0 inner retries (no double-retry storm)"
    );
    assert_eq!(
        res_503.error.as_deref(),
        Some("HTTP 503: temporarily unavailable: rate limit (Retry-After=15)"),
        "zero-retry boundary must preserve original HTTP error text intact"
    );

    // 2. Default `retry_boundary: None` STILL enforces the Timeout / HTTP 504 red line.
    let calls_504 = Arc::new(AtomicUsize::new(0));
    let calls_504_ref = Arc::clone(&calls_504);
    let stream_504 = rpi_agent::stream_fn(move |model, _, _| {
        calls_504_ref.fetch_add(1, Ordering::SeqCst);
        let model_id = model.id.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            let mut msg = AssistantMessage::empty(
                Api::Other("test".into()),
                "flowy",
                model_id,
                0,
            );
            msg.stop_reason = StopReason::Error;
            msg.error_message = Some("HTTP 504 Gateway Timeout".into());
            let _ = producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: msg,
                })
                .await;
        });
        consumer
    });
    let (e2, _) = CollectorEmitter::new();
    let res_504 = run_turn(
        TurnRequest {
            prompt: "timeout red line".into(),
            route: test_route(),
            retry_boundary: None,
            ..TurnRequest::default()
        },
        stream_504,
        Arc::new(e2),
    )
    .await
    .unwrap();
    assert_eq!(calls_504.load(Ordering::SeqCst), 1);
    assert_eq!(res_504.outcome, LoopOutcome::Failed);
    assert!(matches!(
        res_504.incomplete,
        Some(IncompleteStopReason::NeedsVerification { .. })
    ));
}
