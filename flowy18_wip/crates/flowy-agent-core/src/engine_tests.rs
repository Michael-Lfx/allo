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
