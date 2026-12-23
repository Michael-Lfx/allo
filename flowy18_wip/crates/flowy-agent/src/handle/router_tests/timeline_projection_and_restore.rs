use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{MessageSource, SessionRole, WorkAccessMode};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::*;

#[test]
fn router_timeline_anchors_child_cards_by_dispatch_and_revise_turn_across_restart()
 {
    let root = temp_dir("timeline-turn-anchor");
    let gate = PromptGate::new();
    let w1_id_slot: Arc<std::sync::Mutex<Option<String>>> =
        Arc::new(std::sync::Mutex::new(None));
    let w1_id_slot_c = Arc::clone(&w1_id_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("deliver alpha") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-disp-a".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-alpha",
                                "mode": "read_write",
                                "request_id": "req-alpha"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-alpha".into());
                }
                if req.last_user.contains("just chatting") {
                    return MockReply::Text("chat-only-reply".into());
                }
                if req.last_user.contains("deliver beta") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-disp-b".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-beta",
                                "mode": "read_write",
                                "request_id": "req-beta"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-beta".into());
                }
                if req.last_user.contains("revise alpha") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id populated before revise");
                        return MockReply::ToolCalls(vec![(
                            "c-rev-a".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": "worker-alpha-v2",
                                "request_id": "req-alpha-revise"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-alpha".into());
                }
                return MockReply::Text("router-ack".into());
            }
            if req.last_user.contains("worker-alpha-v2") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-a2".into(),
                        "fixture_office_output".into(),
                        json!({ "path": "alpha_v2.pptx", "title": "A2", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("alpha-v2-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-a2".into(),
                        "verify_deck".into(),
                        json!({ "path": "alpha_v2.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("worker-alpha") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-a1".into(),
                        "fixture_office_output".into(),
                        json!({ "path": "alpha_v1.pptx", "title": "A1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("alpha-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-a1".into(),
                        "verify_deck".into(),
                        super::common::verified_deck_args(
                            "alpha_v1.pptx",
                            "A1",
                        ),
                    )]),
                };
            }
            if req.last_user.contains("worker-beta") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-d-b1".into(),
                        "fixture_office_output".into(),
                        json!({ "path": "beta_v1.pptx", "title": "B1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("beta-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-v-b1".into(),
                        "verify_deck".into(),
                        json!({ "path": "beta_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        super::common::office_fixture::OfficeFixture,
    ));
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    let wait_children_done = |label: &str| {
        wait_until(
            Duration::from_secs(6),
            || {
                let works = handle.child_works(&router_id);
                !works.is_empty()
                    && works.iter().all(|w| {
                        !matches!(
                            w.state,
                            ChildWorkState::Queued
                                | ChildWorkState::Running
                                | ChildWorkState::Verifying
                                | ChildWorkState::Stopping
                        )
                    })
            },
            label,
        );
    };

    // Turn 1: deliver alpha -> Worker 1 emits Verification + override commits Artifact.
    handle
        .submit_router_message(&router_id, 7001, "deliver alpha")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v1.pptx"))
            })
        },
        "alpha_v1 verification card projected",
    );
    wait_children_done("w1 turn 1 settled");
    wait_idle(&handle, &router_id, "turn 1 settled");

    let (w1_id, rep_a1, path_a1) = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                report_id,
                artifact_path,
                source_session_id: Some(src),
                ..
            } if artifact_path.ends_with("alpha_v1.pptx") => {
                Some((src.clone(), report_id.clone(), artifact_path.clone()))
            }
            _ => None,
        })
        .expect("w1 alpha_v1 verification card");
    *w1_id_slot.lock().unwrap() = Some(w1_id.clone());
    let art_a1 = handle
        .override_deliver_artifact(&w1_id, &rep_a1, &path_a1)
        .expect("override deliver alpha_v1");

    // Turn 2: plain conversational follow-up (no dispatch).
    handle
        .submit_router_message(&router_id, 7002, "just chatting")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("chat-only-reply"))
            })
        },
        "turn 2 chat reply landed",
    );

    let find_user = |rows: &[ChatLine], needle: &str| -> usize {
        rows.iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains(needle)))
            .unwrap_or_else(|| panic!("missing user turn {needle}"))
    };
    let find_verif = |rows: &[ChatLine], suffix: &str| -> usize {
        rows.iter()
            .position(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with(suffix))
            })
            .unwrap_or_else(|| panic!("missing verification {suffix}"))
    };

    // Assert Turn 1 cards stay strictly before Turn 2 User.
    let assert_pre_beta = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let t1 = find_user(&rows, "deliver alpha");
        let t2 = find_user(&rows, "just chatting");
        let va = find_verif(&rows, "alpha_v1.pptx");
        let aa = rows
            .iter()
            .position(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1))
            .expect("artifact A present");
        assert!(
            t1 < va && va < t2 && t1 < aa && aa < t2,
            "Turn 1 cards must sit strictly between Turn 1 and Turn 2: t1={t1} va={va} aa={aa} t2={t2}"
        );
    };
    assert_pre_beta(&handle);

    // Turn 3: deliver beta -> Worker 2 emits beta_v1.pptx in Turn 3.
    handle
        .submit_router_message(&router_id, 7003, "deliver beta")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("beta_v1.pptx"))
            })
        },
        "beta_v1 verification card projected",
    );
    wait_children_done("w2 turn 3 settled");
    wait_idle(&handle, &router_id, "turn 3 settled");

    // Turn 4: revise alpha via control_work(revise) targeting `w1_id`.
    handle
        .submit_router_message(&router_id, 7004, "revise alpha")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v2.pptx"))
            })
        },
        "alpha_v2 verification card projected after revise",
    );
    wait_children_done("w1 turn 4 settled");
    wait_idle(&handle, &router_id, "turn 4 settled");

    let (rep_a2, path_a2) = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            } if artifact_path.ends_with("alpha_v2.pptx") => {
                Some((report_id.clone(), artifact_path.clone()))
            }
            _ => None,
        })
        .expect("w1 alpha_v2 verification card");

    // Verify zero silent fallback: history.json messages and index.json card_receipts
    // both record distinct non-empty dispatch_receipt_ids for Turn 1 and Turn 4.
    let core_index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history.json");
    let core_w1 = core_index.get(&w1_id).expect("worker w1 in history.json");
    let worker_receipts: Vec<String> = core_w1
        .messages
        .iter()
        .filter(|m| {
            m.role == flowy_agent_core::Role::User
                && matches!(m.source, MessageSource::User)
                && m.display_text.as_deref() != Some("")
        })
        .map(|m| {
            m.dispatch_receipt_id
                .clone()
                .expect("every dispatched/revised Worker turn persists dispatch_receipt_id")
        })
        .collect();
    assert_eq!(
        worker_receipts.len(),
        2,
        "w1 must have Turn 1 dispatch and Turn 4 revise receipts: {worker_receipts:?}"
    );
    assert_ne!(worker_receipts[0].trim(), "");
    assert_ne!(worker_receipts[1].trim(), "");
    assert_ne!(
        worker_receipts[0], worker_receipts[1],
        "Turn 1 dispatch and Turn 4 revise must use distinct receipt_ids"
    );

    let ui_index =
        crate::index::SessionIndex::load(&root).expect("load index.json");
    let ui_w1 = ui_index
        .sessions
        .iter()
        .find(|s| s.id == w1_id)
        .expect("worker w1 in index.json");
    assert_eq!(
        ui_w1
            .card_receipts
            .get(&verification_receipt_key(&rep_a1, &path_a1)),
        Some(&worker_receipts[0])
    );
    assert_eq!(
        ui_w1.card_receipts.get(&artifact_receipt_key(&art_a1)),
        Some(&worker_receipts[0])
    );
    assert_eq!(
        ui_w1
            .card_receipts
            .get(&verification_receipt_key(&rep_a2, &path_a2)),
        Some(&worker_receipts[1])
    );
    assert_eq!(
        ui_w1.active_dispatch_receipt_id.as_deref(),
        Some(worker_receipts[1].as_str())
    );

    let assert_after_revise = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let t1 = find_user(&rows, "deliver alpha");
        let t2 = find_user(&rows, "just chatting");
        let t3 = find_user(&rows, "deliver beta");
        let t4 = find_user(&rows, "revise alpha");
        let va1 = find_verif(&rows, "alpha_v1.pptx");
        let vb = find_verif(&rows, "beta_v1.pptx");
        let va2 = find_verif(&rows, "alpha_v2.pptx");
        let aa = rows
            .iter()
            .position(|l| {
                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1)
            })
            .expect("artifact A present");
        let va1_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v1.pptx")))
            .count();
        let va2_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("alpha_v2.pptx")))
            .count();
        let aa_count = rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_a1))
            .count();
        assert_eq!(va1_count, 1);
        assert_eq!(va2_count, 1);
        assert_eq!(aa_count, 1);
        // Turn 1 cards stay anchored to Turn 1 even after revising `w1_id` in Turn 4;
        // Turn 3's `w2` card stays anchored to Turn 3; revision `alpha_v2` anchors to Turn 4.
        assert!(
            t1 < va1 && va1 < t2 && t1 < aa && aa < t2,
            "Turn 1 cards must remain anchored between t1 and t2 after Turn 4 revise: t1={t1} va1={va1} aa={aa} t2={t2}"
        );
        assert!(
            t2 < t3 && t3 < vb && vb < t4 && t4 < va2,
            "Turn 3 & Turn 4 cards must preserve chronological turn anchors: t2={t2} t3={t3} vb={vb} t4={t4} va2={va2}"
        );
    };
    assert_after_revise(&handle);

    // Normal restart (using persisted sessions/index.json).
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    wait_until(
        Duration::from_secs(5),
        || !reopened.is_initializing(),
        "reopened handle finishes initializing",
    );
    reopened.select_session(&router_id).unwrap();
    assert_after_revise(&reopened);

    // Cold index rebuild restart (delete index.json, reconstruct from history.json).
    drop(reopened);
    std::fs::remove_file(root.join("sessions").join("index.json"))
        .expect("remove index.json for cold rebuild");
    let rebuilt = AgentHandle::with_config(root.to_path_buf(), server.config());
    wait_until(
        Duration::from_secs(5),
        || !rebuilt.is_initializing(),
        "cold-rebuilt handle finishes initializing",
    );
    rebuilt.select_session(&router_id).unwrap();
    assert_after_revise(&rebuilt);
}

#[test]
fn chat_history_multi_router_and_active_workers_zero_clone_benchmark() {
    use flowy_agent_core::{
        ContentBlock, Message, MessageSource, Role, SessionOrigin,
        SessionRecord, SessionRole, WorkAccessMode,
    };

    let sample_messages = |prefix: &str, count: usize| -> Vec<Message> {
        (0..count)
            .map(|idx| Message {
                id: format!("{prefix}-m-{idx}"),
                role: if idx % 2 == 0 {
                    Role::User
                } else {
                    Role::Assistant
                },
                content: vec![ContentBlock::text(format!(
                    "worker payload chunk {idx}"
                ))],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            })
            .collect()
    };

    let root = temp_dir("m1-bench-zero-clone");
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    wait_until(
        Duration::from_secs(5),
        || !handle.is_initializing(),
        "benchmark handle finishes initializing",
    );
    let engine = lock(&handle.inner.engine)
        .clone()
        .expect("engine initialized");

    for r in 0..50_usize {
        let rid = format!("r-hist-{r:03}");
        engine
            .create_session_with_role(
                rid.clone(),
                1_000 + r as u64,
                SessionOrigin::Home,
                None,
                SessionRole::Router,
                None,
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
        for w in 0..2_usize {
            let wid = format!("w-hist-{r:03}-{w}");
            engine
                .insert_session(SessionRecord {
                    id: wid.clone(),
                    updated_at: 1_000 + r as u64,
                    origin: SessionOrigin::Home,
                    role: SessionRole::Worker,
                    root_session_id: Some(rid.clone()),
                    access_mode: WorkAccessMode::ReadOnly,
                    messages: sample_messages(&wid, 20),
                    ..SessionRecord::default()
                })
                .unwrap();
        }
    }

    let active_router = "r-active-bench".to_owned();
    engine
        .create_session_with_role(
            active_router.clone(),
            5_000,
            SessionOrigin::Home,
            None,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )
        .unwrap();
    for w in 1..=2_usize {
        let wid = format!("w-active-{w}");
        engine
            .insert_session(SessionRecord {
                id: wid.clone(),
                updated_at: 5_000 + w as u64,
                origin: SessionOrigin::Home,
                role: SessionRole::Worker,
                root_session_id: Some(active_router.clone()),
                access_mode: WorkAccessMode::ReadOnly,
                messages: sample_messages(&wid, 20),
                ..SessionRecord::default()
            })
            .unwrap();
    }
    drop(engine);
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    wait_until(
        Duration::from_secs(5),
        || !reopened.is_initializing(),
        "reopened benchmark handle finishes initializing",
    );
    reopened.select_session(&active_router).unwrap();
    let mut router_lines = vec![
        ChatLine::User {
            text: "Run parallel tasks".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "Dispatched two active workers.".into(),
            message_id: None,
        },
    ];
    for worker in 1..=2_usize {
        router_lines.push(ChatLine::ToolCall {
            call_id: format!("dispatch-{worker}"),
            name: "dispatch_work".into(),
            target: format!("w-active-{worker}"),
            running: false,
        });
        router_lines.push(ChatLine::ToolResult {
            call_id: String::new(),
            text: json!({ "work_id": format!("w-active-{worker}") })
                .to_string(),
            is_error: false,
        });
    }
    for step in 0..20_usize {
        router_lines.push(ChatLine::ToolCall {
            call_id: format!("step-{step}"),
            name: "query_work_status".into(),
            target: "w-active-1".into(),
            running: false,
        });
    }
    let router_proj = ChatProjection::from_lines(router_lines);
    let worker_projs: Vec<(String, ChatProjection)> = (1..=2_usize)
        .map(|w| {
            let wid = format!("w-active-{w}");
            let mut w_lines = Vec::with_capacity(24);
            for s in 0..20_usize {
                w_lines.push(ChatLine::Assistant {
                    text: format!("stream chunk {s} for {wid}"),
                    message_id: None,
                });
            }
            w_lines.push(ChatLine::Verification {
                report_id: format!("rep-bench-{w}"),
                artifact_path: format!(r"C:\bench\out-{w}.md"),
                artifact_hash: format!("hash-{w}"),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some(wid.clone()),
            });
            (wid, ChatProjection::from_lines(w_lines))
        })
        .collect();
    {
        let mut live = lock(&reopened.inner.state.live);
        live.get_mut(&active_router)
            .expect("active router hydrated into live")
            .projection = router_proj;
        for (wid, proj) in worker_projs {
            live.get_mut(&wid)
                .expect("active child worker hydrated into live")
                .projection = proj;
        }
        drop(live);
    }

    // Warm up once, then sample 100 chat_history() projections across 50 routers.
    let warmup = reopened.chat_history();
    assert_eq!(
        reopened.active_session_id().as_deref(),
        Some(active_router.as_str())
    );
    let has_verifications = |rows: &[ChatLine]| {
        let has_w1 = rows.iter().any(|l| {
            matches!(
                l,
                ChatLine::Verification {
                    report_id,
                    source_session_id: Some(src),
                    ..
                } if report_id == "rep-bench-1" && src == "w-active-1"
            )
        });
        let has_w2 = rows.iter().any(|l| {
            matches!(
                l,
                ChatLine::Verification {
                    report_id,
                    source_session_id: Some(src),
                    ..
                } if report_id == "rep-bench-2" && src == "w-active-2"
            )
        });
        has_w1 && has_w2
    };
    assert!(
        has_verifications(&warmup.rows),
        "projected chat history must surface both active child Worker cards"
    );

    let start = std::time::Instant::now();
    let mut last_rows = Vec::new();
    for _ in 0..100 {
        last_rows = reopened.chat_history().rows;
    }
    let elapsed_us = start.elapsed().as_micros();
    println!(
        "[M1-BENCH] 50 historical Routers + 2 active streaming Workers: chat_history() x100 = {elapsed_us}us ({:.2}us/call), visible_rows={}",
        elapsed_us as f64 / 100.0,
        last_rows.len()
    );
    assert!(has_verifications(&last_rows));
}

#[test]
fn collect_work_dispatch_turns_pairs_batched_tools_and_resets_across_turns() {
    let rows = vec![
        // Turn 0: cancelled mid-call leaving an orphaned `dispatch_work` tool call.
        ChatLine::User {
            text: "aborted turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-aborted".into(),
            running: false,
        },
        // Turn 1: batched `dispatch_work` + `query_work_status`, where result 0 omits `receipt_id`.
        ChatLine::User {
            text: "batch turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-batch-1".into(),
            running: false,
        },
        ChatLine::ToolCall {
            name: "query_work_status".into(),
            target: String::new(),
            call_id: "c-batch-2".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: "c-batch-2".into(),
            text: r#"{"root_session_id":"r-1","works":[]}"#.into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            call_id: "c-batch-1".into(),
            text: r#"{"work_id":"w-batch"}"#.into(),
            is_error: false,
        },
        // Turn 2: non-dispatch tool must not inherit Turn 0's orphaned `dispatch_work`.
        ChatLine::User {
            text: "unrelated turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "read_file".into(),
            target: "note.md".into(),
            call_id: "c-read".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: r#"{"work_id":"w-stale"}"#.into(),
            is_error: false,
        },
        // Turn 3: `control_work(revise)` on w-revise with rcpt-2.
        ChatLine::User {
            text: "revise turn".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-disp-1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-1"}"#.into(),
            is_error: false,
        },
        // Turn 4: idempotent deduplicated replay of rcpt-1 + a fresh revise rcpt-2.
        ChatLine::User {
            text: "replay and revise".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: String::new(),
            call_id: "c-disp-dup".into(),
            running: false,
        },
        ChatLine::ToolCall {
            name: "control_work".into(),
            target: String::new(),
            call_id: "c-rev-2".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-1"}"#.into(),
            is_error: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: r#"{"work_id":"w-revise","receipt_id":"rcpt-2"}"#.into(),
            is_error: false,
        },
    ];
    let user_positions: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            matches!(line, ChatLine::User { .. }).then_some(idx)
        })
        .collect();
    let turns =
        AgentHandle::collect_work_dispatch_turns(&rows, &user_positions);
    assert_eq!(turns.resolve("w-batch", None), Some(1));
    assert_eq!(turns.resolve("w-stale", None), None);
    // Original receipt stays anchored to Turn 3 even after Turn 4 replay & revise.
    assert_eq!(turns.resolve("w-revise", Some("rcpt-1")), Some(3));
    assert_eq!(turns.resolve("w-revise", Some("rcpt-2")), Some(4));
    // Untagged cards fall back to the latest dispatch turn, while an unknown explicit receipt fails closed.
    assert_eq!(turns.resolve("w-revise", None), Some(4));
    assert_eq!(turns.resolve("w-revise", Some("rcpt-unknown")), None);
}

#[test]
fn extract_session_preview_skips_mid_turn_tool_preambles() {
    let during_tools = vec![
        ChatLine::User {
            text: "查一下深圳天气".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "我先试一下：".into(),
            message_id: None,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: "weather".into(),
            call_id: "c1".into(),
            running: false,
        },
        ChatLine::ToolResult {
            call_id: String::new(),
            text: "{\"work_id\":\"w1\"}".into(),
            is_error: false,
        },
    ];
    assert_eq!(
        observer::extract_session_preview(&during_tools).as_deref(),
        Some("查一下深圳天气")
    );

    let mut settled = during_tools;
    settled.push(ChatLine::Assistant {
        text: "深圳今天多云，26°C。".into(),
        message_id: None,
    });
    assert_eq!(
        observer::extract_session_preview(&settled).as_deref(),
        Some("深圳今天多云，26°C。")
    );
}

#[test]
fn work_event_batch_and_prompt_surface_active_sibling_discipline() {
    let root = temp_dir("sibling-discipline");
    let gate = PromptGate::new();
    let seen_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let sb_c = Arc::clone(&seen_batches);
    let sibling_prompt = Arc::new(Mutex::new(String::new()));
    let sp_c = Arc::clone(&sibling_prompt);

    let handle_slot: Arc<Mutex<Option<AgentHandle>>> =
        Arc::new(Mutex::new(None));
    let hs_c = Arc::clone(&handle_slot);
    let rid_slot = Arc::new(Mutex::new(String::new()));
    let rs_c = Arc::clone(&rid_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "two-workers"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-fast".into(),
                            "dispatch_work".into(),
                            json!({"brief": "fast task", "request_id": "req-fast"}),
                        ),
                        (
                            "c-slow".into(),
                            "dispatch_work".into(),
                            json!({"brief": "slow task", "request_id": "req-slow"}),
                        ),
                    ]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    sb_c.lock().unwrap().push(req.last_user.clone());
                    if let (Some(h), rid) = (
                        hs_c.lock().unwrap().as_ref(),
                        rs_c.lock().unwrap().clone(),
                    ) && !rid.is_empty()
                        && sp_c.lock().unwrap().is_empty()
                    {
                        let normal_sys =
                            super::router::build_router_system_prompt(
                                &h.inner, &rid, false,
                            );
                        let announce_sys =
                            super::router::build_router_system_prompt(
                                &h.inner, &rid, true,
                            );
                        assert_eq!(
                            normal_sys, announce_sys,
                            "announcement system prompt must stay byte-identical to preserve L0 KV cache"
                        );
                        *sp_c.lock().unwrap() =
                            super::router::build_router_dynamic_context_tail(
                                &h.inner,
                                &rid,
                                true,
                                &crate::handle::RouterTurnSubmissionContext::default(),
                                None,
                            )
                            .unwrap_or_default();
                    }
                    if req.last_user.contains("active_running=1") {
                        g.record_arrival("fast-finished-while-slow-running");
                    }
                    g.record_arrival("batch-settled");
                    return MockReply::Text("快任务已完成。".into());
                }
                return MockReply::Text("已派发两项任务。".into());
            }
            if req.last_user.contains("slow task") {
                g.enter_and_wait("slow-worker-gate");
            }
            MockReply::Text("done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    *handle_slot.lock().unwrap() = Some(handle.clone());
    *rid_slot.lock().unwrap() = router_id.clone();

    handle
        .submit_router_message(&router_id, 10021, "two-workers")
        .unwrap();
    gate.wait_for_key(
        "fast-finished-while-slow-running",
        Duration::from_secs(5),
    );
    gate.release("slow-worker-gate");
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .iter()
                .all(|w| w.state == ChildWorkState::Completed)
        },
        "all workers completed",
    );
    wait_idle(&handle, &router_id, "all workers settled");

    let batches = seen_batches.lock().unwrap().clone();
    assert!(
        batches
            .iter()
            .any(|b| b
                .contains("[SiblingWorks active_running=1 waiting_user=0]")),
        "first [WorkEventBatch] must report 1 active sibling: {batches:?}"
    );
    let interim_prompt = sibling_prompt.lock().unwrap().clone();
    assert!(
        interim_prompt.contains("Emit ONLY ONE short progress sentence"),
        "announcement prompt with active siblings must enforce 1-sentence brief: {interim_prompt}"
    );
}

#[test]
fn project_messages_with_index_preserves_receipt_across_card_resume_and_isolates_revisions()
 {
    use flowy_agent_core::{ArtifactReceipt, ContentBlock, Message, Role};

    let mut allowed = BTreeSet::new();
    allowed.insert("art-1".to_owned());

    let verify_json = |rep: &str, path: &str, hash: &str| {
        json!({
            "ok": true,
            "report_id": rep,
            "artifact": path,
            "artifact_hash": hash,
            "issues": [],
            "provenance_warnings": []
        })
        .to_string()
    };

    let messages = vec![
        Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("turn 1 brief")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: Some("rcpt-1".into()),
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c1".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-1",
                    "out/v1.pptx",
                    "hash-1",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "resume-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[CardChoiceConfirmed] proceed")],
            source: MessageSource::CardResume,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t2".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c2".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-2",
                    "out/v1b.pptx",
                    "hash-2",
                ))],
                is_error: Some(false),
                artifact: Some(Box::new(ArtifactReceipt {
                    artifact_id: "art-1".into(),
                    delivery_key: "pptx:v1b.pptx".into(),
                    session_id: "w-1".into(),
                    submission_id: "submission-1".into(),
                    tool_call_id: "c2".into(),
                    display_name: "v1b.pptx".into(),
                    media_type: None,
                    size_bytes: 128,
                    sha256: "hash-2".into(),
                    created_at_ms: 1,
                    origin_title_snapshot: String::new(),
                })),
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "u2".into(),
            role: Role::User,
            content: vec![ContentBlock::text("turn 2 revise brief")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: Some("rcpt-2".into()),
            turn_id: None,
            submission: None,
        },
        Message {
            id: "sys-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[WorkEventBatch] info")],
            source: MessageSource::SystemEvent {
                event_kind: "work".into(),
            },
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "internal-empty-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("[internal resume]")],
            source: MessageSource::User,
            display_text: Some(String::new()),
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t3".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c3".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-3",
                    "out/v2.pptx",
                    "hash-3",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "u3-unclaimed".into(),
            role: Role::User,
            content: vec![ContentBlock::text("direct un-claimed prompt")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "t4".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "c4".into(),
                content: vec![ContentBlock::text(verify_json(
                    "rep-unclaimed",
                    "out/v3.pptx",
                    "hash-4",
                ))],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "verify_deck".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ];

    let projected =
        observer::project_messages_with_index(&messages, &allowed, None, None);
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-1", "out/v1.pptx"))
            .map(String::as_str),
        Some("rcpt-1")
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-2", "out/v1b.pptx"))
            .map(String::as_str),
        Some("rcpt-1"),
        "CardResume must preserve prior turn receipt"
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&artifact_receipt_key("art-1"))
            .map(String::as_str),
        Some("rcpt-1")
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-3", "out/v2.pptx"))
            .map(String::as_str),
        Some("rcpt-2"),
        "SystemEvent and empty-display internal turns must preserve receipt"
    );
    assert_eq!(
        projected
            .card_receipts
            .get(&verification_receipt_key("rep-unclaimed", "out/v3.pptx")),
        None,
        "un-claimed user turn must clear prior receipt"
    );
    assert_eq!(projected.active_dispatch_receipt_id, None);
}

#[test]
fn legacy_index_and_messages_deserialize_without_receipt_fields() {
    let legacy_index = json!({
        "id": "w-legacy",
        "title": "Legacy Worker",
        "updated_at": 100
    });
    let decoded_record: crate::index::SessionRecord =
        serde_json::from_value(legacy_index).expect("legacy index record");
    assert!(decoded_record.card_receipts.is_empty());
    assert!(decoded_record.active_dispatch_receipt_id.is_none());
    let encoded_record =
        serde_json::to_string(&decoded_record).expect("encode index record");
    assert!(
        !encoded_record.contains("card_receipts")
            && !encoded_record.contains("active_dispatch_receipt_id"),
        "empty receipt metadata must be skipped in index.json: {encoded_record}"
    );

    let legacy_msg = json!({
        "id": "u-legacy",
        "role": "user",
        "content": [{"type": "text", "text": "legacy prompt"}],
        "source": {"kind": "user"}
    });
    let decoded_msg: flowy_agent_core::Message =
        serde_json::from_value(legacy_msg).expect("legacy message");
    assert!(decoded_msg.dispatch_receipt_id.is_none());
}

#[test]
fn restore_existing_history_replaces_and_clears_active_dispatch_receipt_id() {
    use flowy_agent_core::{
        ContentBlock, Message, Role, SessionRecord, TurnState,
    };

    let verify_json = |rep: &str, path: &str| {
        json!({
            "ok": true,
            "report_id": rep,
            "artifact": path,
            "artifact_hash": format!("hash-{rep}"),
            "issues": [],
            "provenance_warnings": []
        })
        .to_string()
    };
    let make_live =
        |receipt: Option<&str>, status: TurnStatus| LiveSessionState {
            projection: ChatProjection::from_lines(vec![ChatLine::User {
                text: "turn 1".into(),
                message_id: None,
                submission: None,
            }]),
            title: "Worker".into(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status,
            updated_at: 10,
            turn_started_at: None,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            heartbeat: None,
            role: SessionRole::Worker,
            root_session_id: Some("r-1".into()),
            access_mode: WorkAccessMode::ReadWrite,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: receipt.map(str::to_owned),
            last_route_key: None,
            matter_id: None,
            created_in_service_epoch: None,
        };

    // Case A: trailing un-claimed `submission-` turn must clear stale `active_dispatch_receipt_id`.
    let mut live_a = make_live(Some("rcpt-1"), TurnStatus::Completed);
    let record_a = SessionRecord {
        id: "w-1".into(),
        status: TurnState::Completed,
        updated_at: 20,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: Some("rcpt-1".into()),
                turn_id: None,
                submission: None,
            },
            Message {
                id: "submission-2".into(),
                role: Role::User,
                content: vec![ContentBlock::text("direct turn")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-2".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-2".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-2",
                        "out/unclaimed.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    let empty_allowed = BTreeSet::new();
    observer::restore_existing_history(
        &mut live_a,
        record_a,
        &empty_allowed,
        None,
    );
    assert_eq!(live_a.active_dispatch_receipt_id, None);
    assert_eq!(
        live_a
            .card_receipts
            .get(&verification_receipt_key("rep-2", "out/unclaimed.pptx")),
        None
    );

    // Case B1: interrupted turn recovery derives `initial_receipt` from `record.messages[index]`.
    let mut live_b1 = make_live(Some("rcpt-stale"), TurnStatus::Stopped);
    let record_b1 = SessionRecord {
        id: "w-2".into(),
        status: TurnState::Completed,
        updated_at: 30,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: Some("rcpt-2".into()),
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-b1".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-b1".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-b1",
                        "out/b1.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    observer::restore_existing_history(
        &mut live_b1,
        record_b1,
        &empty_allowed,
        None,
    );
    assert_eq!(
        live_b1
            .card_receipts
            .get(&verification_receipt_key("rep-b1", "out/b1.pptx"))
            .map(String::as_str),
        Some("rcpt-2")
    );
    assert_eq!(
        live_b1.active_dispatch_receipt_id.as_deref(),
        Some("rcpt-2")
    );

    // Case B2: interrupted un-claimed turn must clear stale `active_dispatch_receipt_id`.
    let mut live_b2 = make_live(Some("rcpt-stale"), TurnStatus::WaitingForUser);
    let record_b2 = SessionRecord {
        id: "w-3".into(),
        status: TurnState::Completed,
        updated_at: 30,
        messages: vec![
            Message {
                id: "submission-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text("turn 1")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            Message {
                id: "tool-b2".into(),
                role: Role::User,
                content: vec![ContentBlock::ToolResult {
                    tool_call_id: "c-b2".into(),
                    content: vec![ContentBlock::text(verify_json(
                        "rep-b2",
                        "out/b2.pptx",
                    ))],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "verify_deck".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        ..SessionRecord::default()
    };
    observer::restore_existing_history(
        &mut live_b2,
        record_b2,
        &empty_allowed,
        None,
    );
    assert_eq!(
        live_b2
            .card_receipts
            .get(&verification_receipt_key("rep-b2", "out/b2.pptx")),
        None
    );
    assert_eq!(live_b2.active_dispatch_receipt_id, None);
}
