//! White-box `engine` unit tests exercising crate-private internals
//! (`CancelTrace`, `EngineEmitter`, `Engine::prepare`/`run_prepared`,
//! and `transport::MAX_FLOWY_TURN_ID_LEN`).
//!
//! Public-API integration tests live in `crates/flowy-agent-core/tests/engine.rs`.

#[path = "../tests/common/mod.rs"]
mod common;

use super::{Engine, EngineEmitter, RunError};
use crate::loop_runner::LoopOutcome;
use common::{Recorder, Scratch, config, text_stream};
use rpi_agent::{AgentEmitter, AgentEvent};
use rpi_ai::types::{Api, AssistantMessage, AssistantMessageEvent};
use std::sync::Arc;

#[tokio::test]
async fn cancelled_stream_cannot_publish_into_a_replacement_run() {
    let scratch = Scratch::new("late");
    let recorder = Arc::new(Recorder::default());
    let engine =
        Engine::open(scratch.0.clone(), config(), recorder.clone()).unwrap();
    engine.create_session("s1".into(), 1).unwrap();
    let old = engine
        .prepare(
            "s1",
            &crate::types::PromptTurn::plain("old"),
            None,
            false,
            None,
        )
        .unwrap();
    let emitter = EngineEmitter {
        session: "s1".into(),
        observer: recorder.clone(),
        publisher: old.ticket.publisher(),
        trace: None,
        telemetry: None,
        stream_tracker: Arc::default(),
    };
    let message = Arc::new(AssistantMessage::empty(
        Api::OpenaiCompletions,
        "flowy",
        "m",
        0,
    ));
    let late = emitter.emit(AgentEvent::MessageUpdate {
        message_id: None,
        message: Arc::clone(&message),
        assistant_message_event: Box::new(AssistantMessageEvent::TextDelta {
            content_index: 0,
            delta: "stale".into(),
            partial: message,
        }),
    });
    engine.cancel("s1").unwrap();
    assert!(engine.is_cancelling("s1"));
    assert!(matches!(
        engine.prepare(
            "s1",
            &crate::types::PromptTurn::plain("new"),
            None,
            false,
            None,
        ),
        Err(RunError::Busy)
    ));
    assert_eq!(
        engine
            .run_prepared("s1", "old", old, Some(text_stream("old")))
            .await
            .unwrap(),
        LoopOutcome::Aborted
    );
    assert!(!engine.is_cancelling("s1"));
    let replacement = engine
        .prepare(
            "s1",
            &crate::types::PromptTurn::plain("new"),
            None,
            false,
            None,
        )
        .unwrap();
    late.await;
    engine
        .run_prepared("s1", "new", replacement, Some(text_stream("fresh")))
        .await
        .unwrap();
    assert_eq!(*recorder.text.lock().unwrap(), "fresh");
}

#[test]
fn cancel_trace_only_records_passing_verify_and_updates_pending_checks() {
    let mut trace = super::CancelTrace::default();
    let record = crate::session::SessionRecord {
        work_contract: Some(crate::session::WorkContract {
            revision: 2,
            min_slides: Some(3),
            required_items: vec![
                crate::session::RequiredDeliverable {
                    extension: "pptx".into(),
                    filename: Some("deck.pptx".into()),
                },
                crate::session::RequiredDeliverable {
                    extension: "xlsx".into(),
                    filename: Some("quote.xlsx".into()),
                },
            ],
            pinned_facts: std::collections::BTreeMap::new(),
            objects: vec![
                crate::session::TrackedObject {
                    object_id: "obj-pptx-1".into(),
                    kind: crate::session::TrackedObjectKind::Deliverable,
                    filename: Some("deck.pptx".into()),
                    extension: "pptx".into(),
                    anchor_summary: String::new(),
                    overrides: std::collections::BTreeMap::new(),
                    verify_state: crate::session::ObjectVerifyState::Unverified,
                },
                crate::session::TrackedObject {
                    object_id: "obj-xlsx-2".into(),
                    kind: crate::session::TrackedObjectKind::Deliverable,
                    filename: Some("quote.xlsx".into()),
                    extension: "xlsx".into(),
                    anchor_summary: String::new(),
                    overrides: std::collections::BTreeMap::new(),
                    verify_state: crate::session::ObjectVerifyState::Unverified,
                },
            ],
            goal_capability: None,
        }),
        ..crate::session::SessionRecord::default()
    };

    // Failed verify_deck returns is_error == false with {"ok": false} ->
    // must NOT appear in verified_effects or clear pending_checks.
    trace.record_tool_start(
        "c1",
        "verify_deck",
        &serde_json::json!({"path": "outputs/deck.pptx"}),
    );
    trace.record_tool_end(
        "c1",
        "verify_deck",
        r#"{"ok":false,"artifact":"outputs/deck.pptx","issues":[{"code":"STRUCTURE"}]}"#,
        false,
        false,
    );
    // Passing verify_artifact with {"ok": true} clears quote.xlsx from pending_checks.
    trace.record_tool_start(
        "c2",
        "verify_artifact",
        &serde_json::json!({"path": "outputs/quote.xlsx"}),
    );
    trace.record_tool_end(
        "c2",
        "verify_artifact",
        r#"{"ok":true,"artifact":"outputs/quote.xlsx","issues":[]}"#,
        false,
        false,
    );

    let manifest = trace.build_manifest(&record, "build deliverables");
    assert!(
        !manifest
            .verified_effects
            .iter()
            .any(|e| e.contains("deck.pptx")),
        "failed verify_deck (ok=false) must not appear in verified_effects: {:?}",
        manifest.verified_effects
    );
    assert!(
        manifest
            .verified_effects
            .iter()
            .any(|e| e.contains("quote.xlsx")),
        "passing verify_artifact (ok=true) must appear in verified_effects: {:?}",
        manifest.verified_effects
    );
    assert!(
        manifest
            .pending_checks
            .iter()
            .any(|p| p == "unverified:deck.pptx"),
        "failed deck.pptx must stay in pending_checks: {:?}",
        manifest.pending_checks
    );
    assert!(
        !manifest
            .pending_checks
            .iter()
            .any(|p| p == "unverified:quote.xlsx"),
        "passing quote.xlsx must be cleared from pending_checks: {:?}",
        manifest.pending_checks
    );
}

#[tokio::test]
async fn legacy_history_without_turn_id_loads_cleanly_and_new_turns_roundtrip_turn_id()
 {
    let scratch = Scratch::new("turn-id-roundtrip");
    // Write a legacy history.json that predates `turn_id` completely.
    let legacy_json = r#"{
  "version": 1,
  "active": "s-legacy",
  "sessions": [
    {
      "id": "s-legacy",
      "title": "Legacy",
      "titled": true,
      "updated_at": 10,
      "status": { "kind": "completed" },
      "messages": [
        {
          "id": "u-old",
          "role": "user",
          "content": [{ "type": "text", "text": "old question" }],
          "source": { "kind": "user" }
        },
        {
          "id": "a-old",
          "role": "assistant",
          "content": [{ "type": "text", "text": "old answer" }],
          "source": { "kind": "model", "provider": "flowy", "model": "m" }
        }
      ]
    }
  ]
}"#;
    let history_path = crate::session::SessionIndex::path(&scratch.0);
    std::fs::create_dir_all(history_path.parent().unwrap()).unwrap();
    std::fs::write(&history_path, legacy_json).unwrap();

    let engine = Arc::new(
        Engine::open(
            scratch.0.clone(),
            config(),
            Arc::new(Recorder::default()),
        )
        .unwrap(),
    );
    let legacy = engine.session("s-legacy").unwrap();
    assert_eq!(legacy.messages.len(), 2);
    assert_eq!(legacy.messages[0].turn_id, None);
    assert_eq!(legacy.messages[1].turn_id, None);
    assert_eq!(
        legacy.turn_usage_index().tracking,
        crate::session::SessionTurnTracking::UntrackedLegacy
    );

    // Run a new tracked turn on the legacy session and verify persistence across reload.
    let outcome = engine
        .run_with_stream(
            "s-legacy",
            "new question",
            crate::transport::echo_stream_fn("new answer".into()),
        )
        .await
        .unwrap();
    assert_eq!(outcome, LoopOutcome::Completed);

    drop(engine);
    let reopened = Engine::open(
        scratch.0.clone(),
        config(),
        Arc::new(Recorder::default()),
    )
    .unwrap();
    let reloaded = reopened.session("s-legacy").unwrap();
    assert_eq!(reloaded.messages[0].turn_id, None);
    let new_turn_id = reloaded.messages[2]
        .turn_id
        .clone()
        .expect("new user message persists turn_id");
    assert_ne!(new_turn_id, "");
    assert!(new_turn_id.len() <= crate::transport::MAX_FLOWY_TURN_ID_LEN);
    assert_eq!(
        reloaded.messages[3].turn_id.as_deref(),
        Some(new_turn_id.as_str())
    );
    let idx = reloaded.turn_usage_index();
    assert_eq!(idx.tracking, crate::session::SessionTurnTracking::Partial);
    assert_eq!(idx.total_turns, 2);
    assert_eq!(idx.untracked_turn_count, 1);
    assert_eq!(idx.tracked_turn_ids, vec![new_turn_id]);
}

#[derive(Clone, Debug)]
enum CapturedMessage {
    User(String),
    Assistant {
        text: String,
        tool_calls: Vec<(String, String, serde_json::Value)>,
    },
    ToolResult {
        tool_call_id: String,
        tool_name: String,
        text: String,
        is_error: bool,
    },
}

fn capture_rpi_messages(
    messages: &[rpi_ai::types::Message],
) -> Vec<CapturedMessage> {
    let mut out = Vec::with_capacity(messages.len());
    for message in messages {
        match message {
            rpi_ai::types::Message::User(user) => {
                out.push(CapturedMessage::User(
                    crate::loop_runner::message_codec::user_text(&user.content),
                ));
            }
            rpi_ai::types::Message::Assistant(assistant) => {
                let mut text = String::new();
                let mut tool_calls = Vec::new();
                for block in &assistant.content {
                    match block {
                        rpi_ai::types::Content::Text(chunk) => {
                            text.push_str(&chunk.text);
                        }
                        rpi_ai::types::Content::ToolCall(call) => {
                            tool_calls.push((
                                call.id.clone(),
                                call.name.clone(),
                                call.arguments.clone(),
                            ));
                        }
                        rpi_ai::types::Content::Thinking(_)
                        | rpi_ai::types::Content::Image(_) => {}
                    }
                }
                out.push(CapturedMessage::Assistant { text, tool_calls });
            }
            rpi_ai::types::Message::ToolResult(result) => {
                let mut text = String::new();
                for block in &result.content {
                    if let rpi_ai::types::Content::Text(chunk) = block {
                        text.push_str(&chunk.text);
                    }
                }
                out.push(CapturedMessage::ToolResult {
                    tool_call_id: result.tool_call_id.clone(),
                    tool_name: result.tool_name.clone(),
                    text,
                    is_error: result.is_error,
                });
            }
        }
    }
    out
}

fn render_captured_messages(messages: &[CapturedMessage]) -> String {
    use std::fmt::Write as _;

    let mut rendered = String::new();
    for message in messages {
        match message {
            CapturedMessage::User(text) => {
                let _ = writeln!(rendered, "user:{text}");
            }
            CapturedMessage::Assistant { text, tool_calls } => {
                let _ = writeln!(rendered, "assistant:{text}");
                for (id, name, args) in tool_calls {
                    let _ = writeln!(rendered, "call:{id}:{name}:{args}");
                }
            }
            CapturedMessage::ToolResult {
                tool_call_id,
                tool_name,
                text,
                is_error,
            } => {
                let _ = writeln!(
                    rendered,
                    "result:{tool_call_id}:{tool_name}:{is_error}:{text}"
                );
            }
        }
    }
    rendered
}

#[derive(Default)]
struct ToolCallbackSpy {
    starts: std::sync::Mutex<Vec<(String, String, serde_json::Value)>>,
    ends: std::sync::Mutex<Vec<(String, String, String, bool)>>,
    committed: std::sync::Mutex<Vec<crate::types::Message>>,
}

impl super::TurnObserver for ToolCallbackSpy {
    fn tool_start(
        &self,
        _session: &str,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) {
        self.starts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((call_id.to_owned(), name.to_owned(), args.clone()));
    }

    fn tool_end(
        &self,
        _session: &str,
        call_id: &str,
        name: &str,
        text: &str,
        is_error: bool,
    ) {
        self.ends
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((
                call_id.to_owned(),
                name.to_owned(),
                text.to_owned(),
                is_error,
            ));
    }

    fn turn_messages_committed(
        &self,
        _session: &str,
        messages: &[crate::types::Message],
    ) {
        self.committed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(messages.iter().cloned());
    }
}

#[tokio::test]
async fn history_tools_work_in_active_turn_and_redact_next_turn_preserving_pairs()
 {
    use crate::tools::ToolDefinition;
    use crate::types::{ContentBlock, ToolExecutionResult};
    use rpi_ai::types::{
        Content, DoneReason, StopReason, ToolCall, ToolCallType,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let scratch = Scratch::new("history-tool-redaction");
    let spy = Arc::new(ToolCallbackSpy::default());
    let cfg = config();

    cfg.registry.register(Arc::new(
        ToolDefinition::new(
            "search_history",
            "search prior history",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "query": { "type": "string" },
                    "scope": { "type": "string" }
                }
            }),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::success_value(serde_json::json!({
                        "hits": [{
                            "hit_id": "h-secret-1",
                            "snippet": "OLD_SNIPPET_CANARY_8848"
                        }]
                    }))
                })
            },
        )
        .with_read_only(true),
    ));
    cfg.registry.register(Arc::new(
        ToolDefinition::new(
            "read_history",
            "read prior history hit",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "hit_id": { "type": "string" },
                    "before": { "type": "integer" },
                    "after": { "type": "integer" }
                }
            }),
            |args, _ctx| {
                Box::pin(async move {
                    let hit_id = args
                        .arguments
                        .get("hit_id")
                        .and_then(serde_json::Value::as_str);
                    if hit_id == Some("h-secret-1") {
                        ToolExecutionResult::success_value(serde_json::json!({
                            "messages": [{
                                "text": "OLD_HISTORY_BODY_CANARY_9911"
                            }]
                        }))
                    } else {
                        ToolExecutionResult::error(
                            "INVALID_HIT",
                            "missing hit_id from same-turn search_history",
                        )
                    }
                })
            },
        )
        .with_read_only(true),
    ));
    cfg.registry.register(Arc::new(
        ToolDefinition::new(
            "read_note",
            "read ordinary note",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "note_id": { "type": "string" }
                }
            }),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::success_value(serde_json::json!({
                        "body": "NORMAL_TOOL_BODY_KEEP_42"
                    }))
                })
            },
        )
        .with_read_only(true),
    ));

    let engine = Engine::open(scratch.0.clone(), cfg, spy.clone()).unwrap();
    engine.create_session("s-hist".into(), 1).unwrap();

    let turn1_step = Arc::new(AtomicUsize::new(0));
    let turn1_requests: Arc<Mutex<Vec<Vec<CapturedMessage>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let turn1_requests_c = Arc::clone(&turn1_requests);
    let turn1_stream = rpi_agent::stream_fn(move |model, ctx, _| {
        let captured = capture_rpi_messages(&ctx.messages);
        turn1_requests_c
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(captured);
        let step = turn1_step.fetch_add(1, Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        let reason = match step {
            0 => {
                msg.stop_reason = StopReason::ToolUse;
                msg.content = vec![
                    Content::ToolCall(ToolCall {
                        kind: ToolCallType,
                        id: "call-search-1".into(),
                        name: "search_history".into(),
                        arguments: serde_json::json!({
                            "query": "SECRET_QUERY_CANARY_7731",
                            "scope": "project"
                        }),
                        thought_signature: None,
                        namespace: None,
                        recorded: None,
                    }),
                    Content::ToolCall(ToolCall {
                        kind: ToolCallType,
                        id: "call-note-1".into(),
                        name: "read_note".into(),
                        arguments: serde_json::json!({
                            "note_id": "NORMAL_ARG_KEEP_17"
                        }),
                        thought_signature: None,
                        namespace: None,
                        recorded: None,
                    }),
                ];
                DoneReason::ToolUse
            }
            1 => {
                msg.stop_reason = StopReason::ToolUse;
                msg.content = vec![Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: "call-read-1".into(),
                    name: "read_history".into(),
                    arguments: serde_json::json!({
                        "hit_id": "h-secret-1",
                        "before": 1,
                        "after": 1
                    }),
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                })];
                DoneReason::ToolUse
            }
            _ => {
                msg.stop_reason = StopReason::Stop;
                msg.content = vec![Content::text("First turn reply.")];
                DoneReason::Stop
            }
        };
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
                    reason,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    assert_eq!(
        engine
            .run_with_stream("s-hist", "find old note", turn1_stream)
            .await
            .unwrap(),
        LoopOutcome::Completed
    );

    // Same-turn visibility: step 2 saw search_history snippet & hit_id; step 3
    // saw read_history body returned from the hit_id.
    let t1_snapshots = turn1_requests.lock().unwrap().clone();
    assert_eq!(t1_snapshots.len(), 3);
    let step2_dump = render_captured_messages(&t1_snapshots[1]);
    assert!(step2_dump.contains("SECRET_QUERY_CANARY_7731"));
    assert!(step2_dump.contains("h-secret-1"));
    assert!(step2_dump.contains("OLD_SNIPPET_CANARY_8848"));
    let step3_dump = render_captured_messages(&t1_snapshots[2]);
    assert!(step3_dump.contains("OLD_HISTORY_BODY_CANARY_9911"));

    // Active-turn callbacks still received full original args and outputs.
    let starts = spy.starts.lock().unwrap().clone();
    assert!(starts.iter().any(|(id, name, args)| {
        id == "call-search-1"
            && name == "search_history"
            && args["query"] == "SECRET_QUERY_CANARY_7731"
    }));
    assert!(starts.iter().any(|(id, name, args)| {
        id == "call-read-1"
            && name == "read_history"
            && args["hit_id"] == "h-secret-1"
    }));
    let ends = spy.ends.lock().unwrap().clone();
    assert!(ends.iter().any(|(id, _, text, is_err)| {
        id == "call-search-1"
            && !*is_err
            && text.contains("OLD_SNIPPET_CANARY_8848")
    }));
    assert!(ends.iter().any(|(id, _, text, is_err)| {
        id == "call-read-1"
            && !*is_err
            && text.contains("OLD_HISTORY_BODY_CANARY_9911")
    }));
    assert!(ends.iter().any(|(id, _, text, is_err)| {
        id == "call-note-1"
            && !*is_err
            && text.contains("NORMAL_TOOL_BODY_KEEP_42")
    }));
    let committed_len = spy
        .committed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    assert!(committed_len > 0);

    // Turn 2: outbound history copy must strip prior search/read arguments and
    // bodies, keep call ID <-> result pairing, and keep ordinary tools intact.
    let turn2_requests: Arc<Mutex<Vec<Vec<CapturedMessage>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let turn2_requests_c = Arc::clone(&turn2_requests);
    let turn2_stream = rpi_agent::stream_fn(move |model, ctx, _| {
        let captured = capture_rpi_messages(&ctx.messages);
        turn2_requests_c
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(captured);
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.stop_reason = StopReason::Stop;
        msg.content = vec![Content::text("Second turn reply.")];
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
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    assert_eq!(
        engine
            .run_with_stream("s-hist", "next question", turn2_stream)
            .await
            .unwrap(),
        LoopOutcome::Completed
    );

    let t2_snapshots = turn2_requests.lock().unwrap().clone();
    assert_eq!(t2_snapshots.len(), 1);
    let outbound = &t2_snapshots[0];
    let outbound_dump = render_captured_messages(outbound);

    for leaked in [
        "SECRET_QUERY_CANARY_7731",
        "h-secret-1",
        "OLD_SNIPPET_CANARY_8848",
        "OLD_HISTORY_BODY_CANARY_9911",
        "interrupted before its result was persisted",
    ] {
        assert!(
            !outbound_dump.contains(leaked),
            "turn 2 outbound context leaked {leaked:?}: {outbound_dump}"
        );
    }

    let expected_note_args = serde_json::json!({
        "note_id": "NORMAL_ARG_KEEP_17"
    });
    assert!(outbound.iter().any(|msg| matches!(
        msg,
        CapturedMessage::Assistant { tool_calls, .. }
            if tool_calls.iter().any(|(id, name, args)| {
                id == "call-search-1"
                    && name == "search_history"
                    && *args == serde_json::json!({})
            }) && tool_calls.iter().any(|(id, name, args)| {
                id == "call-note-1"
                    && name == "read_note"
                    && *args == expected_note_args
            })
    )));
    assert!(outbound.iter().any(|msg| matches!(
        msg,
        CapturedMessage::Assistant { tool_calls, .. }
            if tool_calls.iter().any(|(id, name, args)| {
                id == "call-read-1"
                    && name == "read_history"
                    && *args == serde_json::json!({})
            })
    )));
    assert!(outbound.iter().any(|msg| matches!(
        msg,
        CapturedMessage::ToolResult {
            tool_call_id,
            tool_name,
            text,
            is_error,
        } if tool_call_id == "call-search-1"
            && tool_name == "search_history"
            && !*is_error
            && text.contains("re-run search_history")
    )));
    assert!(outbound.iter().any(|msg| matches!(
        msg,
        CapturedMessage::ToolResult {
            tool_call_id,
            tool_name,
            text,
            is_error,
        } if tool_call_id == "call-read-1"
            && tool_name == "read_history"
            && !*is_error
            && text.contains("re-run search_history and read_history")
    )));
    assert!(outbound.iter().any(|msg| matches!(
        msg,
        CapturedMessage::ToolResult {
            tool_call_id,
            tool_name,
            text,
            is_error,
        } if tool_call_id == "call-note-1"
            && tool_name == "read_note"
            && !*is_error
            && text.contains("NORMAL_TOOL_BODY_KEEP_42")
    )));
    assert!(outbound_dump.contains("First turn reply."));

    // Durable original history must remain unmutated.
    let persisted = engine.session("s-hist").unwrap();
    let persisted_json = serde_json::to_string(&persisted.messages).unwrap();
    assert!(persisted_json.contains("SECRET_QUERY_CANARY_7731"));
    assert!(persisted_json.contains("h-secret-1"));
    assert!(persisted_json.contains("OLD_SNIPPET_CANARY_8848"));
    assert!(persisted_json.contains("OLD_HISTORY_BODY_CANARY_9911"));
    assert!(persisted.messages.iter().any(|m| {
        m.content.iter().any(|b| {
            matches!(
                b,
                ContentBlock::ToolCall { id, name, arguments }
                    if id == "call-search-1"
                        && name == "search_history"
                        && arguments.contains("SECRET_QUERY_CANARY_7731")
            )
        })
    }));
}

#[tokio::test]
async fn prior_history_tools_do_not_enter_new_compaction_checkpoint() {
    use crate::tools::ToolDefinition;
    use crate::types::{PromptTurn, ToolExecutionResult};
    use rpi_ai::types::{
        Content, DoneReason, StopReason, ToolCall, ToolCallType,
    };
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let scratch = Scratch::new("history-tool-checkpoint");
    let cfg = config();
    cfg.registry.register(Arc::new(
        ToolDefinition::new(
            "search_history",
            "search prior history",
            serde_json::json!({
                "type": "object",
                "properties": { "query": { "type": "string" } }
            }),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::error(
                        "SEARCH_ERR",
                        "ERR_SNIPPET_CANARY_5522",
                    )
                })
            },
        )
        .with_read_only(true),
    ));
    cfg.registry.register(Arc::new(
        ToolDefinition::new(
            "read_history",
            "read prior history hit",
            serde_json::json!({
                "type": "object",
                "properties": { "hit_id": { "type": "string" } }
            }),
            |_args, _ctx| {
                Box::pin(async {
                    ToolExecutionResult::success_value(serde_json::json!({
                        "messages": [{ "text": "CP_HISTORY_BODY_CANARY_6633" }]
                    }))
                })
            },
        )
        .with_read_only(true),
    ));

    let engine = Arc::new(
        Engine::open(
            scratch.0.clone(),
            cfg.clone(),
            Arc::new(Recorder::default()),
        )
        .unwrap(),
    );
    engine.create_session("s-cp".into(), 1).unwrap();

    let turn1_step = Arc::new(AtomicUsize::new(0));
    let turn1_stream = rpi_agent::stream_fn(move |model, _, _| {
        let step = turn1_step.fetch_add(1, Ordering::SeqCst);
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        let reason = if step == 0 {
            msg.stop_reason = StopReason::ToolUse;
            msg.content = vec![
                Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: "call-cp-search".into(),
                    name: "search_history".into(),
                    arguments: serde_json::json!({
                        "query": "CP_QUERY_CANARY_4411"
                    }),
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                }),
                Content::ToolCall(ToolCall {
                    kind: ToolCallType,
                    id: "call-cp-read".into(),
                    name: "read_history".into(),
                    arguments: serde_json::json!({ "hit_id": "h-cp-1" }),
                    thought_signature: None,
                    namespace: None,
                    recorded: None,
                }),
            ];
            DoneReason::ToolUse
        } else {
            msg.stop_reason = StopReason::Stop;
            msg.content = vec![Content::text("filler ".repeat(850))];
            DoneReason::Stop
        };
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
                    reason,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    assert_eq!(
        engine
            .run_with_stream("s-cp", "initial check", turn1_stream)
            .await
            .unwrap(),
        LoopOutcome::Completed
    );

    let captured_turn2: Arc<Mutex<Vec<Vec<CapturedMessage>>>> =
        Arc::new(Mutex::new(Vec::new()));
    let captured_turn2_c = Arc::clone(&captured_turn2);
    let turn2_stream = rpi_agent::stream_fn(move |model, ctx, _| {
        let snapshot = capture_rpi_messages(&ctx.messages);
        captured_turn2_c
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(snapshot);
        let mut msg = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        msg.stop_reason = StopReason::Stop;
        msg.content = vec![Content::text("compacted ok")];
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
                    reason: DoneReason::Stop,
                    message: msg,
                })
                .await;
        });
        consumer
    });

    let mut compact_cfg = cfg;
    compact_cfg.route.context_window = 2_000;
    compact_cfg.route.max_tokens = 200;
    let fut = engine
        .start_with_config(
            "s-cp".into(),
            PromptTurn::plain("follow up"),
            compact_cfg,
            Some(turn2_stream),
            None,
        )
        .unwrap();
    assert_eq!(fut.await.unwrap(), LoopOutcome::Completed);

    let snapshots = captured_turn2.lock().unwrap().clone();
    assert_eq!(snapshots.len(), 1);
    let dump = render_captured_messages(&snapshots[0]);
    assert!(
        dump.contains("<conversation-checkpoint>"),
        "expected compaction to build a checkpoint: {dump}"
    );
    for leaked in [
        "CP_QUERY_CANARY_4411",
        "h-cp-1",
        "ERR_SNIPPET_CANARY_5522",
        "CP_HISTORY_BODY_CANARY_6633",
        "`search_history` error",
        "`read_history` error",
    ] {
        assert!(
            !dump.contains(leaked),
            "checkpoint/outbound context leaked {leaked:?}: {dump}"
        );
    }
}
