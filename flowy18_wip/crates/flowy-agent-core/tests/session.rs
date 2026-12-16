//! Black-box integration tests for `flowy_agent_core::session` public API.

#![expect(
    clippy::unwrap_used,
    reason = "integration test helpers outside #[test]"
)]

use flowy_agent_core::session::{
    SessionIndex, SessionOrigin, SessionRecord, TurnState,
};
use flowy_agent_core::types::{ContentBlock, Message, MessageSource, Role};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("build-test")
            .join(format!(
                "{tag}-{}-{}",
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

fn tool_history() -> Vec<Message> {
    vec![
        Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("read the config")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "a1".into(),
            role: Role::Assistant,
            content: vec![
                ContentBlock::text("I will read it."),
                ContentBlock::ToolCall {
                    id: "call-1".into(),
                    name: "read_file".into(),
                    // Exact raw argument string must survive a round trip.
                    arguments: r#"{"path":"config/app.json","limit":10}"#
                        .into(),
                },
            ],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "AIPC-deepseek-v4-flash".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-1".into(),
                content: vec![ContentBlock::text("{\"port\":8080}")],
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
        Message {
            id: "a2".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("The port is 8080.")],
            source: MessageSource::Model {
                provider: "flowy".into(),
                model: "AIPC-deepseek-v4-flash".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ]
}

fn record() -> SessionRecord {
    SessionRecord {
        id: "session-1".into(),
        title: "config".into(),
        titled: true,
        updated_at: 42,
        status: TurnState::Completed,
        messages: tool_history(),
        todos: Vec::new(),
        origin: SessionOrigin::Unknown,
        workspace: None,
        delivery_commits: Vec::new(),
        ..SessionRecord::default()
    }
}

#[test]
fn tool_arguments_and_pairing_survive_a_round_trip() {
    let scratch = Scratch::new("roundtrip");
    let mut index = SessionIndex {
        active: Some("session-1".into()),
        ..SessionIndex::default()
    };
    index.upsert(record());
    index.save(&scratch.0).unwrap();

    let restored = SessionIndex::load(&scratch.0).unwrap();
    assert_eq!(restored.active.as_deref(), Some("session-1"));
    let session = restored.get("session-1").unwrap();
    assert_eq!(session, &record());
    let Message { content, .. } = &session.messages[1];
    let ContentBlock::ToolCall { arguments, .. } = &content[1] else {
        panic!("tool call block missing after restore");
    };
    assert_eq!(arguments, r#"{"path":"config/app.json","limit":10}"#);
    let ContentBlock::ToolResult {
        tool_call_id,
        is_error,
        ..
    } = &session.messages[2].content[0]
    else {
        panic!("tool result block missing after restore");
    };
    assert_eq!(tool_call_id, "call-1");
    assert_eq!(*is_error, Some(false));
}

#[test]
fn missing_file_is_an_empty_index_not_an_error() {
    let scratch = Scratch::new("missing");
    let index = SessionIndex::load(&scratch.0).unwrap();
    assert_eq!(index.sessions, Vec::new());
    assert!(index.active.is_none());
}

#[test]
fn upsert_replaces_and_orders_by_updated_at() {
    let mut index = SessionIndex::default();
    let mut older = record();
    older.id = "older".into();
    older.updated_at = 1;
    let mut newer = record();
    newer.id = "newer".into();
    newer.updated_at = 2;
    index.upsert(older);
    index.upsert(newer);
    assert_eq!(index.sessions[0].id, "newer");

    let mut updated = record();
    updated.id = "older".into();
    updated.title = "renamed".into();
    updated.updated_at = 3;
    index.upsert(updated);
    assert_eq!(index.sessions.len(), 2);
    assert_eq!(index.get("older").unwrap().title, "renamed");
}

#[test]
fn corrupted_history_is_reported_not_silently_reset() {
    let scratch = Scratch::new("corrupt");
    let dir = scratch.0.join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("history.json"), b"{broken").unwrap();
    assert!(SessionIndex::load(&scratch.0).is_err());
}

#[test]
fn legacy_sessions_have_unknown_origin_and_no_delivery_authority() {
    let record: SessionRecord =
        serde_json::from_str(r#"{"id":"old-session","messages":[]}"#).unwrap();
    assert_eq!(record.origin, SessionOrigin::Unknown);
    assert!(record.workspace.is_none());
    assert_eq!(record.delivery_commits, Vec::new());
    let result: ContentBlock = serde_json::from_str(
        r#"{"type":"tool-result","tool_call_id":"old-call","content":[],"is_error":false}"#,
    ).unwrap();
    assert!(matches!(
        result,
        ContentBlock::ToolResult { artifact: None, .. }
    ));
}

#[test]
fn root_session_id_defaults_to_self_and_omits_when_none() {
    let root_record = SessionRecord {
        id: "s-root".into(),
        ..SessionRecord::default()
    };
    assert_eq!(root_record.effective_root_session_id(), "s-root");
    let serialized = serde_json::to_string(&root_record).unwrap();
    assert!(!serialized.contains("root_session_id"));

    let child_record = SessionRecord {
        id: "s-child".into(),
        root_session_id: Some("s-root".into()),
        ..SessionRecord::default()
    };
    assert_eq!(child_record.effective_root_session_id(), "s-root");
    let roundtrip: SessionRecord =
        serde_json::from_str(&serde_json::to_string(&child_record).unwrap())
            .unwrap();
    assert_eq!(roundtrip.root_session_id.as_deref(), Some("s-root"));
}

#[test]
fn multi_object_work_contract_and_pending_cards_roundtrip_compatibly() {
    use flowy_agent_core::session::{
        DisambiguationOption, FactEntry, FactStatus, ObjectVerifyState,
        PendingCard, StopHandoffManifest, TrackedObject, TrackedObjectKind,
        WorkContract,
    };
    use std::collections::BTreeMap;

    // Legacy WorkContract JSON without `objects` must deserialize cleanly.
    let legacy: WorkContract = serde_json::from_str(
        r#"{"revision":2,"min_slides":3,"pinned_facts":{"quote":"30万"}}"#,
    )
    .unwrap();
    assert_eq!(legacy.revision, 2);
    assert_eq!(legacy.objects, Vec::new());

    let mut ppt_overrides = BTreeMap::new();
    ppt_overrides.insert(
        "date".to_owned(),
        FactEntry {
            value: "2026-12-02".to_owned(),
            status: FactStatus::Confirmed,
            updated_at_ms: 10,
        },
    );
    ppt_overrides.insert(
        "quote".to_owned(),
        FactEntry {
            value: "35万".to_owned(),
            status: FactStatus::PendingProposal,
            updated_at_ms: 11,
        },
    );
    let contract = WorkContract {
        revision: 3,
        required_items: Vec::new(),
        min_slides: Some(3),
        pinned_facts: BTreeMap::from([
            ("quote".to_owned(), "30万".to_owned()),
            ("date".to_owned(), "2026-11-27".to_owned()),
        ]),
        objects: vec![
            TrackedObject {
                object_id: "obj-ppt-1".to_owned(),
                kind: TrackedObjectKind::Deliverable,
                filename: Some("deck.pptx".to_owned()),
                extension: "pptx".to_owned(),
                anchor_summary: "deck.pptx · 2026-12-02".to_owned(),
                overrides: ppt_overrides,
                verify_state: ObjectVerifyState::Passed {
                    report_id: "rep-1".to_owned(),
                    revision: 3,
                },
            },
            TrackedObject {
                object_id: "obj-rec-1".to_owned(),
                kind: TrackedObjectKind::Record,
                filename: None,
                extension: "md".to_owned(),
                anchor_summary: "会议记录".to_owned(),
                overrides: BTreeMap::new(),
                verify_state: ObjectVerifyState::Unverified,
            },
        ],
        goal_capability: None,
    };
    assert_eq!(contract.writable_deliverables().len(), 1);
    let facts = contract.confirmed_facts_for("obj-ppt-1");
    assert_eq!(facts.get("date").map(String::as_str), Some("2026-12-02"));
    assert_eq!(
        facts.get("quote").map(String::as_str),
        Some("30万"),
        "PendingProposal must never override confirmed quote"
    );

    let record = SessionRecord {
        id: "s-multi".to_owned(),
        status: TurnState::WaitingForUser,
        work_contract: Some(contract),
        pending_cards: vec![PendingCard::Disambiguation {
            card_id: "card-1".to_owned(),
            created_at_ms: 100,
            prompt: "把刚才那份的报价改成 32 万元。".to_owned(),
            impact_boundary: "只改所选，其余保持原值".to_owned(),
            options: vec![DisambiguationOption {
                object_id: "obj-ppt-1".to_owned(),
                label: "deck.pptx".to_owned(),
                anchor_summary: "deck.pptx · 2026-12-02".to_owned(),
                extension: "pptx".to_owned(),
            }],
            allow_multi: true,
            dispatch_receipt_id: None,
            submission: None,
        }],
        last_stop_handoff: Some(StopHandoffManifest {
            input_revision: 3,
            command_summary: "cancelled".to_owned(),
            modified_files: vec!["deck.pptx".to_owned()],
            verified_effects: Vec::new(),
            pending_checks: vec!["deck.pptx".to_owned()],
            rollback_hint: "retry or restore".to_owned(),
        }),
        ..SessionRecord::default()
    };
    assert!(!record.status.is_busy());
    assert!(TurnState::Stopping.is_busy());
    let decoded: SessionRecord =
        serde_json::from_str(&serde_json::to_string(&record).unwrap()).unwrap();
    assert_eq!(decoded, record);
}

#[test]
fn message_dispatch_receipt_id_round_trips_and_omits_when_none() {
    let legacy = Message {
        id: "u0".into(),
        role: Role::User,
        content: vec![ContentBlock::text("hi")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    };
    let encoded_none = serde_json::to_string(&legacy).unwrap();
    assert!(
        !encoded_none.contains("dispatch_receipt_id"),
        "None dispatch_receipt_id must be skipped in JSON: {encoded_none}"
    );
    assert!(
        !encoded_none.contains("turn_id"),
        "None turn_id must be skipped in JSON: {encoded_none}"
    );
    let decoded_legacy: Message = serde_json::from_str(&encoded_none).unwrap();
    assert_eq!(decoded_legacy.dispatch_receipt_id, None);
    assert_eq!(decoded_legacy.turn_id, None);

    let mut stamped = legacy;
    stamped.dispatch_receipt_id = Some("rcpt-42".into());
    stamped.turn_id = Some("turn-uuid-42".into());
    let encoded_some = serde_json::to_string(&stamped).unwrap();
    assert!(encoded_some.contains("\"dispatch_receipt_id\":\"rcpt-42\""));
    assert!(encoded_some.contains("\"turn_id\":\"turn-uuid-42\""));
    let decoded: Message = serde_json::from_str(&encoded_some).unwrap();
    assert_eq!(decoded.dispatch_receipt_id.as_deref(), Some("rcpt-42"));
    assert_eq!(decoded.turn_id.as_deref(), Some("turn-uuid-42"));
}

#[test]
fn turn_usage_index_distinguishes_empty_legacy_partial_and_ready() {
    use flowy_agent_core::session::SessionTurnTracking;

    let empty = SessionRecord::default();
    let empty_idx = empty.turn_usage_index();
    assert_eq!(empty_idx.tracking, SessionTurnTracking::Empty);
    assert_eq!(empty_idx.total_turns, 0);

    // Legacy history with tool calls/results has 1 user turn and 0 tracked turn_ids.
    let legacy = record();
    let legacy_idx = legacy.turn_usage_index();
    assert_eq!(legacy_idx.tracking, SessionTurnTracking::UntrackedLegacy);
    assert_eq!(legacy_idx.total_turns, 1);
    assert_eq!(legacy_idx.untracked_turn_count, 1);
    assert_eq!(legacy_idx.tracked_turn_ids.len(), 0);

    // Appending one tracked turn yields Partial.
    let mut mixed = legacy;
    mixed.messages.push(Message {
        id: "u2".into(),
        role: Role::User,
        content: vec![ContentBlock::text("follow up")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: Some("turn-2".into()),
        submission: None,
    });
    let mixed_idx = mixed.turn_usage_index();
    assert_eq!(mixed_idx.tracking, SessionTurnTracking::Partial);
    assert_eq!(mixed_idx.total_turns, 2);
    assert_eq!(mixed_idx.untracked_turn_count, 1);
    assert_eq!(mixed_idx.tracked_turn_ids, vec!["turn-2"]);
    assert_eq!(mixed_idx.latest_turn_id(), Some("turn-2"));

    // Fresh session with all turns tracked yields Ready.
    let tracked = SessionRecord {
        id: "s-ready".into(),
        messages: vec![
            Message {
                id: "u1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("q1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some("turn-a".into()),
                submission: None,
            },
            Message {
                id: "t1".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c1".into(),
                    content: vec![ContentBlock::text("ok")],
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
            Message {
                id: "u2".into(),
                role: Role::User,
                content: vec![ContentBlock::text("q2")],
                source: MessageSource::CardResume,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some("turn-b".into()),
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    let ready_idx = tracked.turn_usage_index();
    assert_eq!(ready_idx.tracking, SessionTurnTracking::Ready);
    assert_eq!(ready_idx.total_turns, 2);
    assert_eq!(ready_idx.untracked_turn_count, 0);
    assert_eq!(ready_idx.tracked_turn_ids, vec!["turn-a", "turn-b"]);
    assert_eq!(ready_idx.latest_turn_id(), Some("turn-b"));
}

#[test]
fn merge_records_orders_multi_turn_router_and_worker_chronologically() {
    use flowy_agent_core::session::{SessionRole, SessionTurnUsageIndex};

    let t1 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
        uuid::NoContext,
        1_764_680_001,
        0,
    ))
    .to_string();
    let w1 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
        uuid::NoContext,
        1_764_680_002,
        0,
    ))
    .to_string();
    let t2 = uuid::Uuid::new_v7(uuid::Timestamp::from_unix(
        uuid::NoContext,
        1_764_680_003,
        0,
    ))
    .to_string();

    // Turn 1 on Router dispatches a Worker, then Turn 2 on Router replies directly.
    // Passing [router, worker] must still sort [t1, w1, t2] so latest_turn_id == t2.
    let router = SessionRecord {
        id: "router-1".into(),
        role: SessionRole::Router,
        updated_at: 1_764_680_003_000,
        messages: vec![
            Message {
                id: "u1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("dispatch task")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some(t1.clone()),
                submission: None,
            },
            Message {
                id: "u2".into(),
                role: Role::User,
                content: vec![ContentBlock::text("quick follow-up")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: Some(t2.clone()),
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    let worker = SessionRecord {
        id: "worker-1".into(),
        role: SessionRole::Worker,
        root_session_id: Some("router-1".into()),
        updated_at: 1_764_680_002_000,
        messages: vec![Message {
            id: "w1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("worker brief")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: Some(w1.clone()),
            submission: None,
        }],
        ..SessionRecord::default()
    };

    let merged = SessionTurnUsageIndex::merge_records([&router, &worker]);
    assert_eq!(merged.tracked_turn_ids, vec![t1, w1, t2.clone()]);
    assert_eq!(merged.latest_turn_id(), Some(t2.as_str()));

    // Non-UUIDv7 custom IDs fall back cleanly to (record.updated_at, encounter_order).
    let older_worker = SessionRecord {
        id: "worker-legacy-id".into(),
        updated_at: 1_000,
        messages: vec![Message {
            id: "w-old".into(),
            role: Role::User,
            content: vec![ContentBlock::text("old")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: Some("custom-worker-turn".into()),
            submission: None,
        }],
        ..SessionRecord::default()
    };
    let newer_router = SessionRecord {
        id: "router-legacy-id".into(),
        updated_at: 2_000,
        messages: vec![Message {
            id: "r-new".into(),
            role: Role::User,
            content: vec![ContentBlock::text("new")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: Some("custom-router-turn".into()),
            submission: None,
        }],
        ..SessionRecord::default()
    };
    let fallback =
        SessionTurnUsageIndex::merge_records([&newer_router, &older_worker]);
    assert_eq!(
        fallback.tracked_turn_ids,
        vec!["custom-worker-turn", "custom-router-turn"]
    );
    assert_eq!(fallback.latest_turn_id(), Some("custom-router-turn"));
}

#[test]
fn history_schema_version_defaults_on_legacy_and_fails_closed_on_future() {
    use flowy_agent_core::CURRENT_HISTORY_SCHEMA_VERSION;

    let fresh = SessionIndex::default();
    assert_eq!(fresh.schema_version, CURRENT_HISTORY_SCHEMA_VERSION);
    assert_eq!(fresh.min_reader_version, CURRENT_HISTORY_SCHEMA_VERSION);

    let legacy_scratch = Scratch::new("legacy-schema");
    let legacy_path = SessionIndex::path(&legacy_scratch.0);
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, br#"{"active":null,"sessions":[]}"#).unwrap();

    let loaded_legacy = SessionIndex::load(&legacy_scratch.0).unwrap();
    assert_eq!(loaded_legacy.schema_version, CURRENT_HISTORY_SCHEMA_VERSION);
    assert_eq!(
        loaded_legacy.min_reader_version,
        CURRENT_HISTORY_SCHEMA_VERSION
    );

    let future_scratch = Scratch::new("future-schema");
    let future_path = SessionIndex::path(&future_scratch.0);
    std::fs::create_dir_all(future_path.parent().unwrap()).unwrap();
    let future_bytes =
        br#"{"schema_version":99,"min_reader_version":99,"active":"s1","sessions":[]}"#;
    std::fs::write(&future_path, future_bytes).unwrap();

    let err = SessionIndex::load(&future_scratch.0).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
    assert_eq!(
        std::fs::read(&future_path).unwrap(),
        future_bytes,
        "fail-closed load must leave newer history.json untouched on disk"
    );
}

#[test]
fn automation_result_and_reminder_messages_are_not_billable_turns() {
    use flowy_agent_core::{AutomationResultMetadata, AutomationRunOutcome};

    let session = SessionRecord {
        id: "s-auto".into(),
        messages: vec![
            Message {
                id: "m-auto".into(),
                role: Role::User,
                content: vec![ContentBlock::text("automation output")],
                source: MessageSource::AutomationResult(Box::new(
                    AutomationResultMetadata {
                        automation_id: "a1".into(),
                        run_id: "r1".into(),
                        title: "Digest".into(),
                        outcome: AutomationRunOutcome::Succeeded,
                        started_at_ms: Some(1_000),
                        duration_secs: Some(3),
                        prompt: "digest".into(),
                        full_body: None,
                    },
                )),
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "m-rem".into(),
                role: Role::User,
                content: vec![ContentBlock::text("standup time")],
                source: MessageSource::Reminder {
                    automation_id: "a2".into(),
                    run_id: "r2".into(),
                    title: "Standup".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };

    let usage = session.turn_usage_index();
    assert_eq!(usage.tracked_turn_ids, Vec::<String>::new());
    assert_eq!(usage.tracking, flowy_agent_core::SessionTurnTracking::Empty);
}

#[test]
fn merge_records_with_runtime_tracks_concurrent_worker_ignores_crash_stale_running_and_counts_flowy_calls()
 {
    use std::collections::{BTreeMap, HashMap, HashSet};

    use flowy_agent_core::{
        InvocationTelemetryKind, InvocationTelemetryRecord,
        InvocationTelemetryStatus, SessionRole, SessionTurnUsageIndex,
        TurnState, TurnUsageRuntimeContext,
    };

    let make_llm =
        |turn_id: &str, provider: &str, status: InvocationTelemetryStatus| {
            InvocationTelemetryRecord {
                kind: InvocationTelemetryKind::LlmCall,
                status,
                turn_index: 1,
                turn_id: Some(turn_id.to_owned()),
                tool_call_id: None,
                tool_name: None,
                started_at_ms: 1_000,
                duration_ms: Some(10),
                ttft_ms: Some(5),
                model_id: Some("qwen3.8-flash".into()),
                provider: Some(provider.to_owned()),
                request_id: None,
                http_status: Some(200),
                error_code: None,
                stop_reason: None,
                input_tokens: Some(100),
                output_tokens: Some(20),
                cache_read_tokens: None,
                cache_write_tokens: None,
                is_sidecar: false,
            }
        };
    let make_tool = |turn_id: &str| InvocationTelemetryRecord {
        kind: InvocationTelemetryKind::ToolCall,
        status: InvocationTelemetryStatus::Ok,
        turn_index: 1,
        turn_id: Some(turn_id.to_owned()),
        tool_call_id: Some("tc-1".into()),
        tool_name: Some("read_file".into()),
        started_at_ms: 1_001,
        duration_ms: Some(5),
        ttft_ms: None,
        model_id: None,
        provider: Some("flowy".into()),
        request_id: None,
        http_status: None,
        error_code: None,
        stop_reason: None,
        input_tokens: None,
        output_tokens: None,
        cache_read_tokens: None,
        cache_write_tokens: None,
        is_sidecar: false,
    };
    let make_msg = |id: &str, turn_id: &str| Message {
        id: id.into(),
        role: Role::User,
        content: vec![ContentBlock::text(id)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: Some(turn_id.into()),
        submission: None,
    };

    // Router completed T#1 and newer T#3; Worker T#2 is still actively running;
    // Crashed Worker W_CRASH has stale persisted TurnState::Running without live RunFence;
    // Stopped Worker W_STOP ended Stopped with an aborted Flowy LLM call.
    let router = SessionRecord {
        id: "router-1".into(),
        role: SessionRole::Router,
        status: TurnState::Idle,
        updated_at: 3_000,
        messages: vec![make_msg("m1", "t1"), make_msg("m3", "t3")],
        telemetry: vec![
            make_llm("t1", "flowy", InvocationTelemetryStatus::Ok),
            make_llm("t1", "flowy", InvocationTelemetryStatus::Ok),
            make_llm("t1", "openai", InvocationTelemetryStatus::Ok),
            make_tool("t1"),
            make_llm("t3", "flowy", InvocationTelemetryStatus::Ok),
            make_llm("stray-untracked", "flowy", InvocationTelemetryStatus::Ok),
        ],
        ..SessionRecord::default()
    };
    let running_worker = SessionRecord {
        id: "worker-active".into(),
        role: SessionRole::Worker,
        root_session_id: Some("router-1".into()),
        status: TurnState::Running,
        updated_at: 2_000,
        messages: vec![make_msg("mw2", "t2")],
        // Simulate handoff boundary where persisted telemetry already has 2 calls
        // while live_telemetry holds 5 in-flight calls -> max(2, 5) == 5 (no 2+5 double count).
        telemetry: vec![
            make_llm("t2", "flowy", InvocationTelemetryStatus::Ok),
            make_llm("t2", "flowy", InvocationTelemetryStatus::Ok),
        ],
        ..SessionRecord::default()
    };
    let crash_stale_worker = SessionRecord {
        id: "worker-crashed".into(),
        role: SessionRole::Worker,
        root_session_id: Some("router-1".into()),
        status: TurnState::Running,
        updated_at: 1_500,
        messages: vec![make_msg("mw-crash", "t-crash")],
        ..SessionRecord::default()
    };
    let stopped_worker = SessionRecord {
        id: "worker-stopped".into(),
        role: SessionRole::Worker,
        root_session_id: Some("router-1".into()),
        status: TurnState::Stopped,
        updated_at: 2_500,
        messages: vec![make_msg("mw-stop", "t-stop")],
        telemetry: vec![make_llm(
            "t-stop",
            "flowy",
            InvocationTelemetryStatus::Aborted,
        )],
        ..SessionRecord::default()
    };

    let active_sessions = HashSet::from(["worker-active".to_owned()]);
    let title_in_flight = HashSet::from(["router-1".to_owned()]);
    let live_calls = HashMap::from([(
        "worker-active".to_owned(),
        BTreeMap::from([("t2".to_owned(), 5_usize)]),
    )]);

    let merged = SessionTurnUsageIndex::merge_records_with_runtime(
        [
            &router,
            &running_worker,
            &crash_stale_worker,
            &stopped_worker,
        ],
        TurnUsageRuntimeContext {
            active_session_ids: Some(&active_sessions),
            title_in_flight_session_ids: Some(&title_in_flight),
            live_llm_calls_by_session: Some(&live_calls),
        },
    );

    assert!(
        merged.is_turn_active("t2"),
        "concurrent running Worker turn T#2 must stay active even though Router T#3 is newer"
    );
    assert!(
        merged.is_turn_active("t1"),
        "Router T#1 must stay active while sidecar generate_title is in flight"
    );
    assert!(
        !merged.is_turn_active("t3"),
        "completed Router T#3 must not be active"
    );
    assert!(
        !merged.is_turn_active("t-crash"),
        "crash-stale persisted TurnState::Running without live RunFence must NEVER mark turn active"
    );
    assert_eq!(merged.observed_calls_for_turn("t1"), 2);
    assert_eq!(merged.observed_calls_for_turn("t2"), 5);
    assert_eq!(merged.observed_calls_for_turn("t3"), 1);
    assert_eq!(merged.observed_calls_for_turn("t-stop"), 1);
    assert!(!merged.observed_llm_calls.contains_key("stray-untracked"));
    assert!(merged.aborted_or_errored_turn_ids.contains("t-stop"));
    assert!(
        merged.aborted_or_errored_turn_ids.contains("t-crash"),
        "crash-stale persisted TurnState::Running must qualify for delayed settlement recheck"
    );
    assert!(!merged.aborted_or_errored_turn_ids.contains("t2"));
}

#[test]
fn pending_card_scope_confirm_serde_roundtrip_and_legacy_compat() {
    use flowy_agent_core::{PendingCard, ScopeConfirmTargetRecord};
    use flowy_agent_store::ActionReversibility;

    let scope_card_reversible = PendingCard::ScopeConfirm {
        card_id: "scope-100-1".into(),
        created_at_ms: 1_734_100_000,
        ticket_id: "tkt-abc-1".into(),
        task_id: "task-1".into(),
        tool_name: "write_file".into(),
        root_dir: "/workspace/q3".into(),
        summary: "write_file: extra.md".into(),
        reversibility: ActionReversibility::ReversibleLocalWrite,
        targets: vec![
            ScopeConfirmTargetRecord {
                relative_path: "extra.md".into(),
                byte_size: Some(128),
                exists_on_disk: true,
                expected_sha256: Some("a".repeat(64)),
            },
            ScopeConfirmTargetRecord {
                relative_path: "new_note.md".into(),
                byte_size: None,
                exists_on_disk: false,
                expected_sha256: None,
            },
        ],
        is_frozen_inventory: true,
        args_hash: "h-args-1".into(),
        allowed_write_targets: vec!["declared.md".into()],
    };
    let scope_card_irreversible = PendingCard::ScopeConfirm {
        card_id: "scope-100-2".into(),
        created_at_ms: 1_734_100_001,
        ticket_id: "tkt-abc-2".into(),
        task_id: "task-2".into(),
        tool_name: "write_file".into(),
        root_dir: "/workspace/q3".into(),
        summary: "write_file: huge.bin".into(),
        reversibility: ActionReversibility::IrreversibleLocal,
        targets: vec![ScopeConfirmTargetRecord {
            relative_path: "huge.bin".into(),
            byte_size: Some(200 * 1024 * 1024),
            exists_on_disk: true,
            expected_sha256: Some("b".repeat(64)),
        }],
        is_frozen_inventory: true,
        args_hash: "h-args-2".into(),
        allowed_write_targets: Vec::new(),
    };
    assert_eq!(scope_card_reversible.card_id(), "scope-100-1");
    assert_eq!(scope_card_reversible.created_at_ms(), 1_734_100_000);
    assert_eq!(scope_card_irreversible.card_id(), "scope-100-2");
    assert_eq!(scope_card_irreversible.created_at_ms(), 1_734_100_001);

    let rec = SessionRecord {
        id: "s-scope-serde".into(),
        status: TurnState::WaitingForUser,
        pending_cards: vec![scope_card_reversible, scope_card_irreversible],
        ..SessionRecord::default()
    };
    let json = serde_json::to_string(&rec).unwrap();
    let decoded: SessionRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(decoded, rec);

    // Legacy JSON lacking any ScopeConfirm fields still decodes cleanly.
    let legacy_json =
        r#"{"id":"legacy-1","title":"Old","updated_at":1,"messages":[]}"#;
    let legacy: SessionRecord = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(legacy.id, "legacy-1");
    assert_eq!(legacy.pending_cards, Vec::new());
}
