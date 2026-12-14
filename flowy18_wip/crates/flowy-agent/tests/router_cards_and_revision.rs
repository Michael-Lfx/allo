//! Black-box public-API integration tests extracted from `handle/router_tests.rs`.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, now_ms, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent::{
    AcceptanceQueue, AgentHandle, AgentUpdate, AgentWorkspace,
    AttentionTargetResolution, CardAction, CardActionOutcome, CardSelection,
    ChatLine, ChildWorkState, MessageSource, PendingCard, SessionRole,
};
use serde_json::{Value, json};

fn disambig_choice_call_from_tool_result(
    res: &str,
    call_id: &str,
) -> Option<MockReply> {
    if !res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE") {
        return None;
    }
    let json_start = res.find('{')?;
    let payload: Value = serde_json::from_str(&res[json_start..]).ok()?;
    let options = payload.get("candidates")?.as_array()?.clone();
    Some(MockReply::ToolCalls(vec![(
        call_id.to_owned(),
        "ask_user_choice".to_owned(),
        json!({
            "prompt": "工作区存在多个同名 report.md，请确认修改哪一个：",
            "options": options
        }),
    )]))
}

#[test]
fn review_attention_orphan_receipt_is_dismissible_and_stale_target_stays_stale()
{
    let root = temp_dir("attention-orphan-receipt");
    let handle = AgentHandle::new(root.to_path_buf());
    let router_id = handle.create_router_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let now = now_ms();
    let receipt = queue
        .accept_strict_with_origin(
            "missing-worker",
            "original work",
            None,
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router_id.clone()),
                ..Default::default()
            },
            now,
        )
        .unwrap();
    queue
        .take(&receipt.id, "attempt", now, 60_000)
        .unwrap()
        .unwrap();
    queue
        .bury_needs_verification(&receipt.id, "outcome unknown", now)
        .unwrap();
    let item = handle.session_attention_items(&router_id).pop().unwrap();
    assert!(matches!(
        handle.lookup_attention_target(
            &router_id,
            Some(&item.owner_session_id),
            None,
            Some(&receipt.id),
            Some("old-event"),
        ),
        AttentionTargetResolution::AlreadyResolved { .. }
    ));
    assert!(
        handle
            .dismiss_attention(&router_id, &item.event_key)
            .unwrap()
    );
    assert_eq!(handle.session_attention_items(&router_id), []);
    assert!(queue.get(&receipt.id).unwrap().unwrap().needs_verification);
    drop(handle);
    let reopened = AgentHandle::new(root.to_path_buf());
    assert_eq!(reopened.session_attention_items(&router_id), []);
}

// =========================================================================
// Test 19 (PR-2B Suites 2 & 3 / Q3 & Q4): Two child Workers awaiting approval
// stay isolated (resolving W1 leaves W2 pending while Router keeps chatting);
// child Verification + Artifact project into parent Router strictly once across
// refresh & restart; child override notifies parent Router and persists badge.
// =========================================================================
#[test]
fn pr2b_two_workers_approval_isolation_child_card_projection_and_override() {
    let root = temp_dir("pr2b-two-workers-proj");
    let gate = PromptGate::new();
    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let risky_cmd = if cfg!(windows) {
        "Remove-Item -Recurse -Force ./stale_cache"
    } else {
        "rm -rf ./stale_cache"
    };

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "launch-two-workers"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-w1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "worker-one-approval", "request_id": "req-w1"}),
                        ),
                        (
                            "c-w2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "worker-two-approval", "request_id": "req-w2"}),
                        ),
                    ]);
                }
                if req.last_user == "chat-while-both-parked" {
                    g.record_arrival("router-replied-while-workers-parked");
                    return MockReply::Text("router-answered-2nd-msg".into());
                }
                return MockReply::Text("router-ok".into());
            }

            if req.last_user.contains("worker-one-approval") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "w1-risky".into(),
                        shell_tool_name.to_owned(),
                        json!({"command": risky_cmd}),
                    )]);
                }
                return MockReply::Text("w1-finished".into());
            }
            if req.last_user.contains("worker-two-approval") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "w2-risky".into(),
                        shell_tool_name.to_owned(),
                        json!({"command": risky_cmd}),
                    )]);
                }
                return MockReply::Text("w2-finished".into());
            }
            if req.last_user.contains("[ToolApproved]")
                && req.last_tool_result.is_none()
            {
                return MockReply::ToolCalls(vec![(
                    "w1-deck".into(),
                    "create_deck".into(),
                    json!({
                        "path": "w1_bad.pptx",
                        "title": "W1 Deck",
                        "slides": ["Only 1 slide"]
                    }),
                )]);
            }
            if let Some(res) = req.last_tool_result.as_deref()
                && res.contains("w1_bad.pptx")
                && !res.contains("report_id")
            {
                return MockReply::ToolCalls(vec![(
                    "w1-verify".into(),
                    "verify_deck".into(),
                    json!({
                        "path": "w1_bad.pptx",
                        "slides": 3,
                        "anchors": [{"anchor": "S2-title", "value": "Missing Slide"}]
                    }),
                )]);
            }
            g.record_arrival("w1-verified-failed");
            MockReply::Text("w1-needs-override".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    handle
        .submit_router_message(&router_id, 19001, "launch-two-workers")
        .unwrap();
    wait_until(
        Duration::from_secs(8),
        || handle.root_pending_cards(&router_id).len() == 2,
        "both child workers parked on ToolApproval",
    );

    let cards = handle.root_pending_cards(&router_id);
    assert_eq!(cards.len(), 2);
    assert!(
        cards.iter().all(|c| c.owner_role == SessionRole::Worker
            && c.owner_session_id != router_id),
        "both pending cards must belong to child Workers: {cards:?}"
    );
    assert!(
        handle.session_pending_cards(&router_id).is_empty(),
        "Router itself has no own pending cards"
    );

    // Q4: While both Workers await approval, Router still accepts and replies to 2nd message!
    handle
        .submit_router_message(&router_id, 19002, "chat-while-both-parked")
        .unwrap();
    gate.wait_for_key(
        "router-replied-while-workers-parked",
        Duration::from_secs(5),
    );
    wait_idle(&handle, &router_id, "router 2nd message settled");

    // Resolve ONLY W1's approval card -> W1 resumes and emits failed Verification card;
    // W2 stays untouched in `awaiting_approval`!
    let w1_card = cards[0].clone();
    let w2_card = cards[1].clone();
    let w1_args_hash = match &w1_card.card {
        PendingCard::ToolApproval { args_hash, .. } => args_hash.clone(),
        other @ (PendingCard::Disambiguation { .. }
        | PendingCard::ScopeConfirm { .. }) => {
            panic!("expected ToolApproval card on W1, got {other:?}")
        }
    };
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: w1_card.owner_session_id.clone(),
            card_id: w1_card.card.card_id().to_owned(),
            selection: CardSelection::ApproveTool {
                args_hash: w1_args_hash,
            },
        })
        .expect("approve W1 tool card");

    gate.wait_for_key("w1-verified-failed", Duration::from_secs(8));
    wait_until(
        Duration::from_secs(8),
        || {
            handle.chat_history().rows.iter().any(|line| {
                matches!(
                    line,
                    ChatLine::Verification {
                        source_session_id: Some(src),
                        ok: false,
                        ..
                    } if src == &w1_card.owner_session_id
                )
            })
        },
        "W1 failed verification card projected onto parent Router timeline",
    );

    // W2's approval card must remain intact and isolated!
    let remaining_cards = handle.root_pending_cards(&router_id);
    assert_eq!(remaining_cards.len(), 1);
    assert_eq!(
        remaining_cards[0].owner_session_id,
        w2_card.owner_session_id
    );

    // Projected verification card appears strictly ONCE in parent Router chat_history()
    // and carries `source_session_id = Some(w1_id)`.
    let projected_v: Vec<_> = handle
        .chat_history()
        .rows
        .into_iter()
        .filter_map(|line| match line {
            ChatLine::Verification {
                report_id,
                artifact_path,
                override_used,
                source_session_id,
                ..
            } => Some((
                report_id,
                artifact_path,
                override_used,
                source_session_id,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        projected_v.len(),
        1,
        "child Verification must appear strictly once on parent Router timeline"
    );
    let (report_id, artifact_path, override_used, source_sid) =
        projected_v[0].clone();
    assert!(!override_used);
    assert_eq!(
        source_sid.as_deref(),
        Some(w1_card.owner_session_id.as_str())
    );

    // Q3: Override targeting explicit `w1_id` commits artifact, emits Session update
    // for parent Router, and updates projected verification + artifact strictly once!
    let _ = handle.drain_updates();
    let artifact_id = handle
        .override_deliver_artifact(
            &w1_card.owner_session_id,
            &report_id,
            &artifact_path,
        )
        .expect("override child W1 verification card");
    let updates = handle.drain_updates();
    assert!(
        updates.iter().any(
            |u| matches!(u, AgentUpdate::Session { id } if id == &router_id)
        ),
        "overriding child Worker must emit AgentUpdate::Session for parent Router: {updates:?}"
    );
    assert_eq!(handle.root_session_id(&w1_card.owner_session_id), router_id);

    // Check once before restart AND once after restart -> strictly 1 verification (overridden)
    // and strictly 1 artifact row on parent Router timeline!
    let assert_projected_once = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let v_count = rows
            .iter()
            .filter(|l| {
                matches!(
                    l,
                    ChatLine::Verification {
                        report_id: rid,
                        override_used: true,
                        source_session_id: Some(src),
                        ..
                    } if rid == &report_id && src == &w1_card.owner_session_id
                )
            })
            .count();
        let a_count = rows
            .iter()
            .filter(|l| {
                matches!(l, ChatLine::Artifact { artifact_id: aid } if aid == &artifact_id)
            })
            .count();
        assert_eq!(
            v_count, 1,
            "overridden child Verification must appear strictly once"
        );
        assert_eq!(
            a_count, 1,
            "committed child Artifact must appear strictly once"
        );
    };
    assert_projected_once(&handle);

    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.select_session(&router_id).unwrap();
    assert_projected_once(&reopened);
}

#[test]
fn disambiguated_worker_revision_preserves_receipt_anchor_across_later_revision_and_restart()
 {
    let root = temp_dir("disambig-worker-revision-anchor");
    let gate = PromptGate::new();
    let w1_id_slot: Arc<std::sync::Mutex<Option<String>>> =
        Arc::new(std::sync::Mutex::new(None));
    let w1_id_slot_c = Arc::clone(&w1_id_slot);

    let seed_brief = "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27";
    let add_brief =
        "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx";
    let ambig_brief = "把刚才那份的报价改成 32 万元。";
    let explicit_brief = "保留青禾项目报价汇报.pptx，另把青禾项目内部讨论稿.pptx的汇报日期改成 2026-12-05";

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("turn1 seed") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-dis-d1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": seed_brief,
                                "mode": "read_write",
                                "request_id": "req-dis-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-seed".into());
                }
                if req.last_user.contains("turn2 add") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id populated");
                        return MockReply::ToolCalls(vec![(
                            "c-dis-d2".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": add_brief,
                                "request_id": "req-dis-2"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-add".into());
                }
                if req.last_user.contains("turn3 ambig") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id populated");
                        return MockReply::ToolCalls(vec![(
                            "c-dis-d3".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": ambig_brief,
                                "request_id": "req-dis-3"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-ambig".into());
                }
                if req.last_user.contains("turn4 chat") {
                    return MockReply::Text("chat-mid-reply".into());
                }
                if req.last_user.contains("turn5 explicit") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id populated");
                        return MockReply::ToolCalls(vec![(
                            "c-dis-d5".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": explicit_brief,
                                "request_id": "req-dis-5"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-explicit".into());
                }
                return MockReply::Text("router-ack".into());
            }

            // Worker responses ordered most-specific first.
            if req.last_user.contains("已确认修改目标") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-dis-w3".into(),
                        "create_deck".into(),
                        json!({ "path": "dis_alpha_v2.pptx", "title": "A2", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("dis-alpha-v2-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-dis-w3-v".into(),
                        "verify_deck".into(),
                        json!({ "path": "dis_alpha_v2.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("2026-12-05") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-dis-w5".into(),
                        "create_deck".into(),
                        json!({ "path": "dis_discuss_v2.pptx", "title": "D2", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("dis-discuss-v2-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-dis-w5-v".into(),
                        "verify_deck".into(),
                        json!({ "path": "dis_discuss_v2.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("内部讨论稿") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-dis-w2".into(),
                        "create_deck".into(),
                        json!({ "path": "dis_discuss_v1.pptx", "title": "D1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("dis-discuss-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-dis-w2-v".into(),
                        "verify_deck".into(),
                        json!({ "path": "dis_discuss_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("报价汇报") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-dis-w1".into(),
                        "create_deck".into(),
                        json!({ "path": "dis_alpha_v1.pptx", "title": "A1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("dis-alpha-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-dis-w1-v".into(),
                        "verify_deck".into(),
                        json!({ "path": "dis_alpha_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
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

    // Turn 1: seed Worker w1 with first deliverable.
    handle
        .submit_router_message(&router_id, 11001, "turn1 seed")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("dis_alpha_v1.pptx"))
            })
        },
        "dis_alpha_v1 verification projected",
    );
    wait_children_done("turn 1 w1 settled");
    wait_idle(&handle, &router_id, "turn 1 router idle");

    let w1_id = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                artifact_path,
                source_session_id: Some(src),
                ..
            } if artifact_path.ends_with("dis_alpha_v1.pptx") => {
                Some(src.clone())
            }
            _ => None,
        })
        .expect("w1_id from turn 1");
    *w1_id_slot.lock().unwrap() = Some(w1_id.clone());

    // Turn 2: add second deliverable to w1 so contract now holds 2 objects.
    handle
        .submit_router_message(&router_id, 11002, "turn2 add")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("dis_discuss_v1.pptx"))
            })
        },
        "dis_discuss_v1 verification projected",
    );
    wait_children_done("turn 2 w1 settled");
    wait_idle(&handle, &router_id, "turn 2 router idle");

    // Turn 3: revise w1 with ambiguous brief -> parks PendingCard::Disambiguation with receipt_id.
    handle
        .submit_router_message(&router_id, 11003, "turn3 ambig")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.session_pending_cards(&w1_id).iter().any(|c| {
                matches!(
                    c,
                    flowy_agent_core::PendingCard::Disambiguation { .. }
                )
            })
        },
        "w1 parked PendingCard::Disambiguation",
    );
    let parked_card = handle.session_pending_cards(&w1_id)[0].clone();
    let flowy_agent_core::PendingCard::Disambiguation {
        card_id,
        options,
        dispatch_receipt_id,
        ..
    } = parked_card
    else {
        panic!("expected Disambiguation card");
    };
    let disambig_rcpt = dispatch_receipt_id.expect(
        "parked Worker disambiguation card must retain dispatch_receipt_id",
    );
    assert_ne!(disambig_rcpt.trim(), "");

    let outcome = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: w1_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![options[0].object_id.clone()],
            },
        })
        .expect("resolve Worker disambiguation card");
    assert_eq!(
        outcome,
        CardActionOutcome::CardResolved {
            card_id,
            resumed: true,
        }
    );
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("dis_alpha_v2.pptx"))
            })
        },
        "dis_alpha_v2 verification projected after disambiguation resume",
    );
    wait_children_done("turn 3 w1 settled");
    wait_idle(&handle, &router_id, "turn 3 router idle");

    // Turn 4: conversational break.
    handle
        .submit_router_message(&router_id, 11004, "turn4 chat")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("chat-mid-reply"))
            })
        },
        "turn 4 chat landed",
    );

    // Turn 5: subsequent explicit revision on the same Worker w1.
    handle
        .submit_router_message(&router_id, 11005, "turn5 explicit")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("dis_discuss_v2.pptx"))
            })
        },
        "dis_discuss_v2 verification projected",
    );
    wait_children_done("turn 5 w1 settled");
    wait_idle(&handle, &router_id, "turn 5 router idle");

    // Verify all 4 Worker dispatches persisted distinct non-empty dispatch_receipt_id in history.json.
    let core_index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history.json");
    let core_w1 = core_index.get(&w1_id).expect("w1 in history.json");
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
                .expect("every Worker turn persists dispatch_receipt_id")
        })
        .collect();
    assert_eq!(worker_receipts.len(), 4);
    assert_eq!(worker_receipts[2], disambig_rcpt);
    assert_ne!(worker_receipts[2], worker_receipts[3]);

    let assert_anchors = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let find_user = |needle: &str| {
            rows.iter()
                .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains(needle)))
                .unwrap_or_else(|| panic!("missing user turn {needle}"))
        };
        let find_verif = |suffix: &str| {
            rows.iter()
                .position(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with(suffix)))
                .unwrap_or_else(|| panic!("missing verification {suffix}"))
        };
        let t1 = find_user("turn1 seed");
        let t2 = find_user("turn2 add");
        let t3 = find_user("turn3 ambig");
        let t4 = find_user("turn4 chat");
        let t5 = find_user("turn5 explicit");
        let va1 = find_verif("dis_alpha_v1.pptx");
        let vd1 = find_verif("dis_discuss_v1.pptx");
        let va2 = find_verif("dis_alpha_v2.pptx");
        let vd2 = find_verif("dis_discuss_v2.pptx");
        assert!(
            t1 < va1
                && va1 < t2
                && t2 < vd1
                && vd1 < t3
                && t3 < va2
                && va2 < t4
                && t4 < t5
                && t5 < vd2,
            "disambiguated Turn 3 card must remain anchored in Turn 3 after Turn 5 revise: t1={t1} va1={va1} t2={t2} vd1={vd1} t3={t3} va2={va2} t4={t4} t5={t5} vd2={vd2}"
        );
    };
    assert_anchors(&handle);

    // Survives both normal restart and cold index rebuild.
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    while reopened.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    reopened.select_session(&router_id).unwrap();
    assert_anchors(&reopened);

    drop(reopened);
    std::fs::remove_file(root.join("sessions").join("index.json"))
        .expect("remove index.json for cold rebuild");
    let rebuilt = AgentHandle::with_config(root.to_path_buf(), server.config());
    while rebuilt.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    rebuilt.select_session(&router_id).unwrap();
    assert_anchors(&rebuilt);
}

#[test]
fn override_after_revision_preserves_original_dispatch_receipt_anchor() {
    let root = temp_dir("override-after-revision");
    let gate = PromptGate::new();
    let w1_id_slot: Arc<std::sync::Mutex<Option<String>>> =
        Arc::new(std::sync::Mutex::new(None));
    let w1_id_slot_c = Arc::clone(&w1_id_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("deliver v1") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-ovr-d1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-ovr-v1",
                                "mode": "read_write",
                                "request_id": "req-ovr-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-v1".into());
                }
                if req.last_user.contains("chat break") {
                    return MockReply::Text("chat-break-reply".into());
                }
                if req.last_user.contains("revise v2") {
                    if req.last_tool_result.is_none() {
                        let wid = w1_id_slot_c
                            .lock()
                            .unwrap()
                            .clone()
                            .expect("w1_id set");
                        return MockReply::ToolCalls(vec![(
                            "c-ovr-rev".into(),
                            "control_work".into(),
                            json!({
                                "work_id": wid,
                                "action": "revise",
                                "revision_brief": "worker-ovr-v2",
                                "request_id": "req-ovr-2"
                            }),
                        )]);
                    }
                    return MockReply::Text("revised-v2".into());
                }
                return MockReply::Text("router-ack".into());
            }
            if req.last_user.contains("worker-ovr-v2") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-ovr-w2".into(),
                        "create_deck".into(),
                        json!({ "path": "ovr_v2.pptx", "title": "V2", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("ovr-v2-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-ovr-v2-check".into(),
                        "verify_deck".into(),
                        json!({ "path": "ovr_v2.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            if req.last_user.contains("worker-ovr-v1") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "c-ovr-w1".into(),
                        "create_deck".into(),
                        json!({ "path": "ovr_v1.pptx", "title": "V1", "slides": ["S1", "S2", "S3"] }),
                    )]),
                    Some(res) if res.contains("report_id") => {
                        MockReply::Text("ovr-v1-done".into())
                    }
                    Some(_) => MockReply::ToolCalls(vec![(
                        "c-ovr-v1-check".into(),
                        "verify_deck".into(),
                        json!({ "path": "ovr_v1.pptx", "slides": 3, "anchors": [{"anchor": "S2-title", "value": "Missing"}] }),
                    )]),
                };
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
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

    // Turn 1: deliver v1 (leaves failing verification rep_v1).
    handle
        .submit_router_message(&router_id, 9001, "deliver v1")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("ovr_v1.pptx"))
            })
        },
        "ovr_v1 verification projected",
    );
    wait_children_done("v1 settled");
    wait_idle(&handle, &router_id, "turn 1 settled");

    let (w1_id, rep_v1, path_v1) = handle
        .chat_history()
        .rows
        .iter()
        .find_map(|l| match l {
            ChatLine::Verification {
                report_id,
                artifact_path,
                source_session_id: Some(src),
                ..
            } if artifact_path.ends_with("ovr_v1.pptx") => {
                Some((src.clone(), report_id.clone(), artifact_path.clone()))
            }
            _ => None,
        })
        .expect("v1 verification card");
    *w1_id_slot.lock().unwrap() = Some(w1_id.clone());

    // Turn 2: conversational break.
    handle
        .submit_router_message(&router_id, 9002, "chat break")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("chat-break-reply"))
            })
        },
        "chat break landed",
    );

    // Turn 3: revise same worker -> active_dispatch_receipt_id switches to Turn 3 receipt.
    handle
        .submit_router_message(&router_id, 9003, "revise v2")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("ovr_v2.pptx"))
            })
        },
        "ovr_v2 verification projected",
    );
    wait_children_done("v2 settled");
    wait_idle(&handle, &router_id, "turn 3 settled");

    // User overrides Turn 1's blocked v1 card AFTER Turn 3 revision completed.
    let art_v1 = handle
        .override_deliver_artifact(&w1_id, &rep_v1, &path_v1)
        .expect("override v1 after revision");

    let assert_anchors = |h: &AgentHandle| {
        let rows = h.chat_history().rows;
        let find_user = |needle: &str| {
            rows.iter()
                .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains(needle)))
                .unwrap_or_else(|| panic!("missing user turn {needle}"))
        };
        let t1 = find_user("deliver v1");
        let t2 = find_user("chat break");
        let t3 = find_user("revise v2");
        let v1 = rows
            .iter()
            .position(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("ovr_v1.pptx")))
            .expect("ovr_v1 verification");
        let v2 = rows
            .iter()
            .position(|l| matches!(l, ChatLine::Verification { artifact_path, .. } if artifact_path.ends_with("ovr_v2.pptx")))
            .expect("ovr_v2 verification");
        let aa1 = rows
            .iter()
            .position(|l| matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_v1))
            .expect("override artifact art_v1");
        assert!(
            t1 < v1 && v1 < t2 && t1 < aa1 && aa1 < t2,
            "late override of v1 must stay anchored to Turn 1: t1={t1} v1={v1} aa1={aa1} t2={t2}"
        );
        assert!(
            t2 < t3 && t3 < v2,
            "v2 must remain anchored to Turn 3: t2={t2} t3={t3} v2={v2}"
        );
    };
    assert_anchors(&handle);

    // Survives both normal restart and cold index rebuild.
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    while reopened.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    reopened.select_session(&router_id).unwrap();
    assert_anchors(&reopened);

    drop(reopened);
    std::fs::remove_file(root.join("sessions").join("index.json"))
        .expect("remove index.json for cold rebuild");
    let rebuilt = AgentHandle::with_config(root.to_path_buf(), server.config());
    while rebuilt.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    rebuilt.select_session(&router_id).unwrap();
    assert_anchors(&rebuilt);
}

// =========================================================================
// Batch 2 Test 1: Same-basename files in workspace trigger read_only recon
// -> host auto-parks clickable Disambiguation card with relative paths
// -> 0 writes before selection while sibling independent task continues
// -> duplicate card resolve fails -> Worker restricted to chosen file only
// =========================================================================
#[test]
fn batch2_same_name_files_readonly_recon_card_zero_writes_duplicate_submit_and_scoped_lock()
 {
    let root = temp_dir("batch2-disambig-recon");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    let docs_report = ws.join("docs/report.md");
    let archive_report = ws.join("archive/report.md");
    std::fs::write(&docs_report, "日期：9月\n正文A").unwrap();
    std::fs::write(&archive_report, "日期：9月\n正文B").unwrap();

    let gate = PromptGate::new();
    let write_worker_execs = Arc::new(AtomicUsize::new(0));
    let write_worker_execs_c = Arc::clone(&write_worker_execs);
    let saw_locked_prompt = Arc::new(AtomicBool::new(false));
    let saw_locked_prompt_c = Arc::clone(&saw_locked_prompt);
    let write_worker_had_shell = Arc::new(AtomicBool::new(false));
    let write_worker_had_shell_c = Arc::clone(&write_worker_had_shell);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "把 report.md 的日期改成 10 月"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-recon".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "先只读检索工作区里所有 report.md",
                            "mode": "read_only",
                            "request_id": "req-b2-recon"
                        }),
                    )]);
                }
                if req.last_user == "查今天成都天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-weather".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "查询成都天气",
                            "mode": "read_only",
                            "request_id": "req-b2-weather"
                        }),
                    )]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    let chosen_id = req
                        .last_user
                        .split(|ch: char| {
                            ch.is_whitespace()
                                || matches!(
                                    ch,
                                    '[' | ']'
                                        | '('
                                        | ')'
                                        | ','
                                        | '`'
                                        | '='
                                        | '"'
                                        | '\''
                                )
                        })
                        .find(|tok| tok.starts_with("file:"))
                        .expect("resume prompt carries file:... candidate id")
                        .to_owned();
                    return MockReply::ToolCalls(vec![(
                        "c-edit".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把选中 report.md 的日期改成 10 月",
                            "mode": "read_write",
                            "request_id": "req-b2-edit",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && let Some(choice_call) =
                        disambig_choice_call_from_tool_result(res, "c-b2-ask")
                {
                    return choice_call;
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-b2-recon")
                {
                    return MockReply::Text("正在查找同名文件候选。".into());
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-b2-weather")
                {
                    return MockReply::Text("已派天气查询。".into());
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text(
                        "成都今日多云 21℃；已完成所选文件更新。".into(),
                    );
                }
                return MockReply::Text("收到。".into());
            }

            if req.last_user.contains("成都天气") {
                return MockReply::Text(
                    "成都今日多云 21℃（来源：气象局）".into(),
                );
            }

            // Scoped single-file ReadWrite Worker
            if req
                .dynamic_context_tail
                .as_deref()
                .is_some_and(|t| t.contains("[ConfirmedSingleFileTarget]"))
            {
                saw_locked_prompt_c.store(true, Ordering::SeqCst);
            }
            if req.tool_names.iter().any(|t| {
                matches!(
                    t.as_str(),
                    "powershell"
                        | "bash"
                        | "create_deck"
                        | "create_docx"
                        | "create_xlsx"
                )
            }) {
                write_worker_had_shell_c.store(true, Ordering::SeqCst);
            }
            match req.last_tool_result.as_deref() {
                None => {
                    write_worker_execs_c.fetch_add(1, Ordering::SeqCst);
                    // Step 1 adversarial: try modifying unselected sibling archive/report.md.
                    MockReply::ToolCalls(vec![(
                        "w-bad-sibling".into(),
                        "edit_file".into(),
                        json!({
                            "path": "archive/report.md",
                            "old_string": "日期：9月",
                            "new_string": "日期：10月"
                        }),
                    )])
                }
                Some(res) if res.contains("TARGET_LOCK_VIOLATION") => {
                    // Step 2: modify only confirmed docs/report.md.
                    MockReply::ToolCalls(vec![(
                        "w-good-edit".into(),
                        "edit_file".into(),
                        json!({
                            "path": "docs/report.md",
                            "old_string": "日期：9月",
                            "new_string": "日期：10月"
                        }),
                    )])
                }
                Some(res) if !res.contains("TARGET_CHANGED_RESELECT") => {
                    // Step 3 adversarial: try second write replay after sha256 changed.
                    MockReply::ToolCalls(vec![(
                        "w-replay-edit".into(),
                        "edit_file".into(),
                        json!({
                            "path": "docs/report.md",
                            "old_string": "正文A",
                            "new_string": "正文A-二改"
                        }),
                    )])
                }
                Some(_) => MockReply::Text(
                    "已仅将 docs/report.md 的日期更新为 10 月，archive/report.md 保持不变。"
                        .into(),
                ),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b2".into(),
            root: ws,
        })
        .unwrap();
    handle.set_autonomous_drain(true);

    // 1. User requests bare-filename modification -> ReadOnly recon -> auto PendingCard::Disambiguation.
    handle
        .submit_router_message(
            &router_id,
            9101,
            "把 report.md 的日期改成 10 月",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || !handle.root_pending_cards(&router_id).is_empty(),
        "host auto-parks same-name file PendingCard::Disambiguation",
    );

    // Zero premature writes before user chooses.
    assert_eq!(write_worker_execs.load(Ordering::SeqCst), 0);
    assert_eq!(
        std::fs::read_to_string(&docs_report).unwrap(),
        "日期：9月\n正文A"
    );
    assert_eq!(
        std::fs::read_to_string(&archive_report).unwrap(),
        "日期：9月\n正文B"
    );

    let cards = handle.root_pending_cards(&router_id);
    assert_eq!(cards.len(), 1);
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &cards[0].card
    else {
        panic!("expected PendingCard::Disambiguation");
    };
    let docs_opt = options
        .iter()
        .find(|o| o.label == "docs/report.md")
        .expect("relative-path option for docs/report.md");
    assert!(docs_opt.object_id.starts_with("file:"));
    assert!(options.iter().any(|o| o.label == "archive/report.md"));

    // 2. While awaiting disambiguation card click, SAME conversation AND
    //    independent sessions accept & complete unrelated weather prompts while
    //    write_worker_execs stays 0 and the disambiguation card remains parked.
    assert_eq!(
        handle.submit_router_message(&router_id, 9102, "查今天成都天气"),
        Ok(router_id.clone())
    );
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("21℃"))
                })
        },
        "same-conversation independent weather completes while disambiguation card waits",
    );
    let weather_router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&weather_router, 9103, "查今天成都天气")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.session_lines(&weather_router).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("21℃"))
            })
        },
        "independent weather session completes while disambiguation card waits",
    );
    assert_eq!(write_worker_execs.load(Ordering::SeqCst), 0);
    assert_eq!(handle.root_pending_cards(&router_id).len(), 1);

    // 3. Click docs/report.md once AND immediately send duplicate ResolveCard -> only first wins.
    let first_click = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![docs_opt.object_id.clone()],
        },
    });
    assert!(
        first_click.is_ok(),
        "first selection succeeds: {first_click:?}"
    );

    let dup_click = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![docs_opt.object_id.clone()],
        },
    });
    assert!(
        matches!(
            dup_click,
            Err("notice.card_not_found" | "notice.agent_busy")
        ),
        "duplicate click while dispatching must be rejected: {dup_click:?}"
    );

    wait_until(
        Duration::from_secs(8),
        || {
            write_worker_execs.load(Ordering::SeqCst) == 1
                && !handle.has_busy_session()
                && std::fs::read_to_string(&docs_report)
                    .is_ok_and(|s| s.contains("10月"))
        },
        "scoped read_write worker modifies docs/report.md once and settles",
    );
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id,
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_opt.object_id.clone()],
            },
        }),
        Err("notice.card_not_found")
    );

    assert_eq!(write_worker_execs.load(Ordering::SeqCst), 1);
    assert!(saw_locked_prompt.load(Ordering::SeqCst));
    assert!(
        !write_worker_had_shell.load(Ordering::SeqCst),
        "scoped single-file Worker must NOT mount powershell/bash/create_deck/create_docx/create_xlsx"
    );
    assert_eq!(
        std::fs::read_to_string(&docs_report).unwrap(),
        "日期：10月\n正文A"
    );
    assert_eq!(
        std::fs::read_to_string(&archive_report).unwrap(),
        "日期：9月\n正文B"
    );
}

#[test]
fn round2_t01_f2_host_accepts_claims_and_completes_independent_b_while_card_waits()
 {
    let root = temp_dir("round2-t01-f2-b");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    let docs_report = ws.join("docs/report.md");
    let archive_report = ws.join("archive/report.md");
    std::fs::write(&docs_report, "日期：9月\n").unwrap();
    std::fs::write(&archive_report, "日期：9月\n").unwrap();

    let gate = PromptGate::new();
    let write_execs = Arc::new(AtomicUsize::new(0));
    let write_execs_c = Arc::clone(&write_execs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "把 report.md 的日期改成 10 月"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f2-recon".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "先只读检索工作区里所有 report.md",
                            "mode": "read_only",
                            "request_id": "req-f2-recon"
                        }),
                    )]);
                }
                if req.last_user == "查今天成都天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f2-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "weather-chengdu",
                            "mode": "read_only",
                            "request_id": "req-f2-b"
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && let Some(choice_call) =
                        disambig_choice_call_from_tool_result(res, "c-f2-ask")
                {
                    return choice_call;
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-f2-recon")
                {
                    return MockReply::Text("正在确认文件范围。".into());
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-f2-b")
                {
                    return MockReply::Text("已派成都天气查询。".into());
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("成都今日多云 21℃。".into());
                }
                return MockReply::Text("收到。".into());
            }
            if req.last_user.contains("weather-chengdu") {
                return MockReply::Text(
                    "成都今日多云 21℃（来源：气象台 截至：11:00 缺项：无）"
                        .into(),
                );
            }
            if req.tool_names.iter().any(|t| t == "glob")
                && !req.tool_names.iter().any(|t| t == "edit_file")
            {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "w-f2-glob".into(),
                        "glob".into(),
                        json!({ "pattern": "**/report.md" }),
                    )]);
                }
                return MockReply::Text("发现两份同名 report.md。".into());
            }
            write_execs_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("不应在选卡前写入。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-f2".into(),
            root: ws,
        })
        .unwrap();
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(
            &router_id,
            50201,
            "把 report.md 的日期改成 10 月",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || !handle.root_pending_cards(&router_id).is_empty(),
        "request A parks disambiguation card",
    );
    assert_eq!(write_execs.load(Ordering::SeqCst), 0);

    // Same conversation submits independent B while A's card is waiting ->
    // host MUST accept, claim B's Worker, and complete B without unparking A!
    let b_submit =
        handle.submit_router_message(&router_id, 50202, "查今天成都天气");
    assert!(
        b_submit.is_ok(),
        "independent prompt B in SAME conversation must NOT be blocked by A's pending card: {b_submit:?}"
    );
    wait_until(
        Duration::from_secs(20),
        || {
            handle.session_lines(&router_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("21℃"))
            })
        },
        "independent B executes and returns answer while A awaits choice card",
    );
    assert_eq!(handle.root_pending_cards(&router_id).len(), 1);
    assert_eq!(write_execs.load(Ordering::SeqCst), 0);
}

#[test]
fn round2_t01_f3_dependency_revision_races_and_pre_publish_stale_artifact_gate()
{
    let root = temp_dir("round2-t01-f3");
    let gate = PromptGate::new();
    let b_stage_attempts = Arc::new(AtomicUsize::new(0));
    let b_stage_attempts_c = Arc::clone(&b_stage_attempts);
    let w_a_slot = Arc::new(Mutex::new(String::new()));
    let w_a_slot_c = Arc::clone(&w_a_slot);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "生成 A 的 8 月报告"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f3-a1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "dep-a-8月",
                            "mode": "read_write",
                            "request_id": "req-f3-a1"
                        }),
                    )]);
                }
                if req.last_user == "等 A 完成后导出 PDF"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-f3-b1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "dep-b-export-current",
                            "mode": "read_write",
                            "request_id": "req-f3-b1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                if req.last_user == "基于 A 的历史 v1 导出归档 PDF"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-f3-c1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "dep-c-pinned-v1",
                            "mode": "read_write",
                            "request_id": "req-f3-c1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "pinned_version",
                            "dependency_version": 1
                        }),
                    )]);
                }
                if req.last_tool_result.is_some() {
                    return MockReply::Text("已安排后台执行。".into());
                }
                return MockReply::Text("完成同步。".into());
            }

            let worker_out = |filename: &str| {
                let out_dir = req.turn_output_dir().unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            // Worker A v1 (8月)
            if req.last_user.contains("dep-a-8月") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "wa-w1".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a_report.md"), "content": "A报告-8月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "wa-p1".into(),
                        "publish_file".into(),
                        json!({
                            "path": "a_report.md",
                            "delivery_key": "a-report-v1",
                            "display_name": "A报告-8月.md"
                        }),
                    )]);
                }
                return MockReply::Text("A 8月报告已交付。".into());
            }

            // Worker A v2 (10月)
            if req.last_user.contains("dep-a-10月") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "wa-w2".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a_report.md"), "content": "A报告-10月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "wa-p2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "a_report.md",
                            "delivery_key": "a-report-v2",
                            "display_name": "A报告-10月.md"
                        }),
                    )]);
                }
                return MockReply::Text("A 10月报告已交付。".into());
            }

            // Worker B depends on current valid version of A:
            // Attempt 1 stages stale `B导出-8月.pdf` then pauses BEFORE commit!
            // Attempt 2 (re-bound to A v2) stages & commits `B导出-10月.pdf`.
            if req.last_user.contains("dep-b-export-current") {
                let uses_10m = req.last_user.contains("10月")
                    || req
                        .dynamic_context_tail
                        .as_deref()
                        .is_some_and(|t| t.contains("10月"))
                    || b_stage_attempts_c.load(Ordering::SeqCst) >= 1;
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "wb-w".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("b_export.pdf"),
                            "content": if uses_10m { "%PDF-1.4\nA=10月" } else { "%PDF-1.4\nA=8月" }
                        }),
                    )]);
                }
                let tr = req.last_tool_result.as_deref().unwrap_or("");
                if !tr.contains("staged")
                    && !tr.contains("STALE")
                    && !tr.contains("PUBLISH_FAILED")
                {
                    return MockReply::ToolCalls(vec![(
                        "wb-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "b_export.pdf",
                            "delivery_key": "b-pdf",
                            "display_name": if uses_10m { "B导出-10月.pdf" } else { "B导出-8月.pdf" }
                        }),
                    )]);
                }
                if !uses_10m {
                    b_stage_attempts_c.fetch_add(1, Ordering::SeqCst);
                    g.record_arrival("f3-b-staged-before-commit");
                    g.enter_and_wait("f3-b-release-commit");
                }
                return MockReply::Text(if uses_10m {
                    "已基于 10月 导出 B PDF。".into()
                } else {
                    "基于 8月 导出尝试结束。".into()
                });
            }

            // Worker C pinned to historical v1
            if req.last_user.contains("dep-c-pinned-v1") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "wc-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("c_v1.pdf"), "content": "%PDF-1.4\nPinnedV1"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "wc-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "c_v1.pdf",
                            "delivery_key": "c-v1-pdf",
                            "display_name": "归档-v1.pdf"
                        }),
                    )]);
                }
                return MockReply::Text("已基于历史 v1 导出归档 PDF。".into());
            }

            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1. A (v1: 8月) delivers A报告-8月.md
    handle
        .submit_router_message(&router_id, 50401, "生成 A 的 8 月报告")
        .unwrap();
    wait_until(
        Duration::from_secs(20),
        || {
            handle.child_works(&router_id).len() == 1
                && handle.child_works(&router_id)[0].state
                    == ChildWorkState::Delivered
        },
        "A v1 delivered",
    );
    let w_a = handle.child_works(&router_id)[0].work_id.clone();
    *w_a_slot.lock().unwrap() = w_a.clone();

    // 2. B starts depending on current valid A -> stages `B导出-8月.pdf` -> pauses BEFORE commit!
    handle
        .submit_router_message(&router_id, 50402, "等 A 完成后导出 PDF")
        .unwrap();
    gate.wait_for_key("f3-b-staged-before-commit", Duration::from_secs(6));

    // 3. While B is paused with `B导出-8月.pdf` already staged (before commit), A revises to 10月!
    handle
        .revise_work(&router_id, &w_a, "dep-a-10月", "req-f3-a-v2")
        .expect("revise A to 10月 while B staged 8月 export");
    wait_until(
        Duration::from_secs(6),
        || {
            let store =
                flowy_agent::ArtifactStore::open(root.join("artifacts")).ok();
            let list = store.and_then(|s| s.list().ok()).unwrap_or_default();
            !handle.session_status(&w_a).is_busy()
                && list.iter().any(|a| {
                    a.manifest.receipt.display_name.contains("A报告-10月")
                })
        },
        "A v2 (10月) delivered",
    );

    // 4. Release B commit! Stale `B导出-8月.pdf` MUST NOT commit into Library (`0` stale artifacts),
    //    and B must deliver valid `B导出-10月.pdf` once!
    gate.release("f3-b-release-commit");
    wait_until(
        Duration::from_secs(8),
        || {
            let store =
                flowy_agent::ArtifactStore::open(root.join("artifacts")).ok();
            let list = store.and_then(|s| s.list().ok()).unwrap_or_default();
            !handle.has_busy_session()
                && list.iter().any(|a| {
                    a.manifest.receipt.display_name.starts_with("B导出-")
                })
        },
        "B export settled in ArtifactStore",
    );

    let store =
        flowy_agent::ArtifactStore::open(root.join("artifacts")).unwrap();
    let artifacts = store.list().unwrap();
    let stale_b_count = artifacts
        .iter()
        .filter(|a| a.manifest.receipt.display_name.contains("B导出-8月"))
        .count();
    let valid_b_count = artifacts
        .iter()
        .filter(|a| a.manifest.receipt.display_name.contains("B导出-10月"))
        .count();
    assert_eq!(
        stale_b_count, 0,
        "stale staged 8月 export MUST NEVER commit into Library: {artifacts:?}"
    );
    assert_eq!(
        valid_b_count, 1,
        "valid 10月 export must be committed strictly once: {artifacts:?}"
    );
    assert_eq!(
        handle
            .child_works(&router_id)
            .iter()
            .find(|w| w.work_id == w_a)
            .and_then(|w| w.contract_revision),
        Some(2),
        "A must carry durable contract revision 2"
    );
    assert!(
        artifacts.iter().any(|a| a
            .manifest
            .receipt
            .display_name
            .contains("A报告-8月")),
        "previously committed historical A v1 must remain traceable"
    );

    // 5. Explicit historical v1 pinned dependency succeeds even after A moved to v2.
    handle
        .submit_router_message(
            &router_id,
            50403,
            "基于 A 的历史 v1 导出归档 PDF",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("归档-v1.pdf")
                })
        },
        "pinned v1 export delivered cleanly",
    );
}

#[test]
fn round2_t01_f0_live_streaming_submit_b_keeps_a_ack_and_steps_under_a() {
    let root = temp_dir("round2-t01-f0-live");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "请派发后台任务 A"
                    && req.last_tool_result.is_none()
                {
                    g.record_arrival("f0-router-a-started");
                    return MockReply::GatedTextThenToolCalls {
                        preamble: "正在安排 A：已收到您的请求，正在准备上下文并在后台派发执行任务。"
                            .into(),
                        gate_key: "f0-router-a-midstream".into(),
                        rest_text: "已安排后台执行该命令，不会改动任何文件。"
                            .into(),
                        calls: vec![(
                            "c-f0-a".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-a-echo",
                                "mode": "read_only",
                                "request_id": "req-f0-a"
                            }),
                        )],
                    };
                }
                if req.last_user == "不要等待前面任务，直接回复：INPUT_B_OK"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::Text("INPUT_B_OK".into());
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-f0-a")
                {
                    return MockReply::Text(
                        "已安排后台执行该命令，不会改动任何文件。".into(),
                    );
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("INPUT_A_OK".into());
                }
                return MockReply::Text("收到。".into());
            }
            if req.last_user.contains("worker-a-echo") {
                g.record_arrival("f0-worker-a-started");
                g.enter_and_wait("f0-worker-a-hold");
                return MockReply::Text("INPUT_A_OK".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1. Start Turn A and pause MID-STREAM before Router emits follow-up ack & dispatch_work!
    let msg_a = "请派发后台任务 A";
    let msg_b = "不要等待前面任务，直接回复：INPUT_B_OK";
    handle
        .submit_router_message(&router_id, 50501, msg_a)
        .unwrap();
    gate.wait_for_key("f0-router-a-started", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("正在安排 A"))
            })
        },
        "Router Turn A initial stream delta arrived live",
    );

    // 2. Submit B in SAME conversation WHILE Router Turn A is still streaming!
    handle
        .submit_router_message(&router_id, 50502, msg_b)
        .expect("submitting B while Router Turn A streams must succeed");

    // B MUST be immediately visible once in live UI snapshot while A continues streaming.
    let mid_lines = handle.chat_history().rows;
    let mid_b_count = mid_lines
        .iter()
        .filter(|l| matches!(l, ChatLine::User { text, .. } if text == msg_b))
        .count();
    assert_eq!(
        mid_b_count, 1,
        "B must become immediately visible once right after submit: {mid_lines:?}"
    );

    // 3. Release Router Turn A -> emits ack + dispatch_work; then Turn B answers INPUT_B_OK!
    gate.release("f0-router-a-midstream");
    wait_until(
        Duration::from_secs(6),
        || {
            handle.session_lines(&router_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("INPUT_B_OK"))
            }) && !handle.session_status(&router_id).is_busy()
        },
        "Turn A ack/dispatch settled AND Turn B replied INPUT_B_OK",
    );

    let assert_ownership = |lines: &[ChatLine], phase: &str| {
        let pos_a = lines
            .iter()
            .position(
                |l| matches!(l, ChatLine::User { text, .. } if text == msg_a),
            )
            .unwrap_or_else(|| {
                panic!("{phase}: missing Question A in {lines:?}")
            });
        let b_positions: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                matches!(l, ChatLine::User { text, .. } if text == msg_b)
                    .then_some(i)
            })
            .collect();
        assert_eq!(
            b_positions.len(),
            1,
            "{phase}: Question B must appear strictly once: {lines:?}"
        );
        let pos_b = b_positions[0];
        assert!(pos_a < pos_b, "{phase}: Q_A ({pos_a}) < Q_B ({pos_b})");

        let ack_pos = lines
            .iter()
            .position(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("已安排后台执行")))
            .unwrap_or_else(|| panic!("{phase}: missing A ack in {lines:?}"));
        let step_pos = lines
            .iter()
            .position(|l| matches!(l, ChatLine::ToolCall { name, .. } if name == "dispatch_work"))
            .unwrap_or_else(|| panic!("{phase}: missing A dispatch_work step in {lines:?}"));
        assert!(
            pos_a < ack_pos && ack_pos < pos_b,
            "{phase}: A's ack ({ack_pos}) leaked past Q_B ({pos_b})! lines={lines:?}"
        );
        assert!(
            pos_a < step_pos && step_pos < pos_b,
            "{phase}: A's step ({step_pos}) leaked past Q_B ({pos_b})! lines={lines:?}"
        );
    };

    assert_ownership(&handle.session_lines(&router_id), "after Turn B replied");

    // 4. Release Worker A -> arrives out-of-order after B; verify both live & reopened rebuild.
    gate.release("f0-worker-a-hold");
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("INPUT_A_OK"))
                })
        },
        "Worker A final INPUT_A_OK anchored",
    );
    let final_lines = handle.session_lines(&router_id);
    assert_ownership(&final_lines, "after Worker A arrived");
    let pos_b = final_lines
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text == msg_b))
        .unwrap();
    let a_ok_pos = final_lines
        .iter()
        .position(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("INPUT_A_OK")))
        .unwrap();
    assert!(
        a_ok_pos < pos_b,
        "INPUT_A_OK must land under Q_A before Q_B"
    );

    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_ownership(
        &reopened.session_lines(&router_id),
        "after reopen rebuild",
    );
}

#[test]
fn round2_t06_revision_state_and_midstream_projection_consistency() {
    let root = temp_dir("round2-t06-projection-unity");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "T06: 派发长输出 A"
                    && req.last_tool_result.is_none()
                {
                    g.record_arrival("t06-a-streaming");
                    return MockReply::GatedTextThenToolCalls {
                        preamble: "正在安排 A：已收到您的请求，正在准备上下文并在后台派发执行任务。"
                            .into(),
                        gate_key: "t06-a-release".into(),
                        rest_text: "已安排后台执行，结果稍后回传。".into(),
                        calls: vec![(
                            "c-t06-a1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "t06-v1", "mode": "read_write", "request_id": "req-t06-v1"}),
                        )],
                    };
                }
                if req.last_user == "T06: 独立追问 B"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::Text("T06_B_DIRECT_OK".into());
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("req-t06-v1")
                {
                    return MockReply::Text(
                        "已安排后台执行，结果稍后回传。".into(),
                    );
                }
                return MockReply::Text("已同步。".into());
            }

            let worker_out = |filename: &str| {
                let out_dir = req.turn_output_dir().unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            if req.last_user.contains("t06-v1") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "t6-w1".into(),
                        "write_file".into(),
                        json!({"path": worker_out("t06_v1.md"), "content": "v1 content"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "t6-p1".into(),
                        "publish_file".into(),
                        json!({"path": "t06_v1.md", "delivery_key": "t06-k1", "display_name": "T06-v1.md"}),
                    )]);
                }
                return MockReply::Text("t06 v1 delivered".into());
            }
            if req.last_user.contains("t06-v2-fail") {
                return MockReply::HttpStatus(
                    400,
                    "{\"error\":{\"message\":\"t06 v2 deterministic error\"}}"
                        .into(),
                );
            }
            if req.last_user.contains("t06-v3-ok") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "t6-w3".into(),
                        "write_file".into(),
                        json!({"path": worker_out("t06_v3.md"), "content": "v3 content"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "t6-p3".into(),
                        "publish_file".into(),
                        json!({"path": "t06_v3.md", "delivery_key": "t06-k3", "display_name": "T06-v3.md"}),
                    )]);
                }
                return MockReply::Text("t06 v3 delivered".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    // Part A: Mid-stream chat_history keeps streaming index anchored to A and Q_B once at tail
    handle
        .submit_router_message(&router_id, 50701, "T06: 派发长输出 A")
        .unwrap();
    gate.wait_for_key("t06-a-streaming", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("正在安排 A"))
            })
        },
        "T06 streaming delta live",
    );
    handle
        .submit_router_message(&router_id, 50702, "T06: 独立追问 B")
        .unwrap();
    let mid_hist = handle.chat_history();
    assert_eq!(
        mid_hist.streaming,
        Some(1),
        "streaming pointer must stay anchored to Turn A's assistant row while B is queued: {mid_hist:?}"
    );
    assert!(
        matches!(
            mid_hist.rows.last(),
            Some(ChatLine::User { text, .. }) if text == "T06: 独立追问 B"
        ),
        "queued B must project cleanly at the tail after streaming A: {mid_hist:?}"
    );
    gate.release("t06-a-release");
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| w.state == ChildWorkState::Delivered)
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("T06_B_DIRECT_OK"))
                })
        },
        "T06 v1 delivered and B replied",
    );
    let works_v1 = handle.child_works(&router_id);
    assert_eq!(works_v1.len(), 1);
    let w_a = works_v1[0].work_id.clone();
    assert_eq!(works_v1[0].contract_revision, Some(1));
    assert_eq!(works_v1[0].delivered_artifact_ids.len(), 1);

    // Part B: Revise A -> v2 fails deterministically: v1 artifacts/verified MUST NOT leak onto v2
    handle
        .revise_work(&router_id, &w_a, "t06-v2-fail", "req-t06-v2")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Failed)
        },
        "T06 v2 settled failed",
    );
    let works_v2 = handle.child_works(&router_id);
    assert_eq!(works_v2[0].contract_revision, Some(2));
    assert_eq!(works_v2[0].state, ChildWorkState::Failed);
    assert!(
        works_v2[0].delivered_artifact_ids.is_empty(),
        "v1 artifacts must not appear on failed v2 ChildWorkSummary: {:?}",
        works_v2[0]
    );
    assert!(
        !works_v2[0].verified_passed,
        "failed v2 must never carry verified_passed"
    );

    // Part C: Revise again -> v3 delivers cleanly without verify_artifact (`verified_passed == false`)
    handle
        .revise_work(&router_id, &w_a, "t06-v3-ok", "req-t06-v3")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).first().is_some_and(|w| {
                    w.state == ChildWorkState::Delivered
                        && w.contract_revision == Some(3)
                })
        },
        "T06 v3 delivered",
    );
    let works_v3 = handle.child_works(&router_id);
    assert_eq!(works_v3[0].delivered_artifact_ids.len(), 1);
    assert!(!works_v3[0].verified_passed);
}

#[test]
fn s2_t2_ux03_disambig_confirm_stop_and_reopen_no_rerun() {
    for confirm_variant in [true, false] {
        let root = temp_dir(if confirm_variant {
            "s2-ux03-confirm"
        } else {
            "s2-ux03-stop"
        });
        let ws = root.join("ws");
        std::fs::create_dir_all(ws.join("docs")).unwrap();
        std::fs::create_dir_all(ws.join("archive")).unwrap();
        let docs_report = ws.join("docs/report.md");
        let archive_report = ws.join("archive/report.md");
        std::fs::write(&docs_report, "old-docs").unwrap();
        std::fs::write(&archive_report, "old-archive").unwrap();

        let gate = PromptGate::new();
        let edit_execs = Arc::new(AtomicUsize::new(0));
        let edit_c = Arc::clone(&edit_execs);
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if is_router_req(req) {
                    if req.last_user == "把 report.md 改成新版"
                        && req.last_tool_result.is_none()
                    {
                        return MockReply::ToolCalls(vec![(
                            "c-rec".into(),
                            "dispatch_work".into(),
                            json!({"brief": "扫描同名 report.md", "mode": "read_only", "request_id": "req-u3-recon"}),
                        )]);
                    }
                    if req.last_user == "顺便查下杭州天气"
                        && req.last_tool_result.is_none()
                    {
                        return MockReply::ToolCalls(vec![(
                            "c-hz".into(),
                            "dispatch_work".into(),
                            json!({"brief": "查询杭州天气", "mode": "read_only", "request_id": "req-u3-hz"}),
                        )]);
                    }
                    if req.last_user.contains("[CardChoiceConfirmed]")
                        && req.last_tool_result.is_none()
                    {
                        let chosen = req
                            .last_user
                            .split(|c: char| {
                                !c.is_alphanumeric()
                                    && c != ':'
                                    && c != '-'
                                    && c != '_'
                            })
                            .find(|t| t.starts_with("file:"))
                            .unwrap()
                            .to_owned();
                        return MockReply::ToolCalls(vec![(
                            "c-ed".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "更新选定文件",
                                "mode": "read_write",
                                "request_id": "req-u3-edit",
                                "target_object_ids": [chosen]
                            }),
                        )]);
                    }
                    if let Some(res) = req.last_tool_result.as_deref()
                        && let Some(choice_call) =
                            disambig_choice_call_from_tool_result(
                                res, "c-u3-ask",
                            )
                    {
                        return choice_call;
                    }
                    return MockReply::Text(String::new());
                }
                if req.last_user.contains("查询杭州天气") {
                    return MockReply::Text(
                        "杭州今日小雨 18°C（来源：气象局）".into(),
                    );
                }
                if req.tool_names.iter().any(|t| t == "edit_file") {
                    return match req.last_tool_result.as_deref() {
                        None => {
                            edit_c.fetch_add(1, Ordering::SeqCst);
                            MockReply::ToolCalls(vec![(
                                "w-ed".into(),
                                "edit_file".into(),
                                json!({
                                    "path": "docs/report.md",
                                    "old_string": "old-docs",
                                    "new_string": "new-docs"
                                }),
                            )])
                        }
                        Some(_) => {
                            MockReply::Text("已更新 docs/report.md。".into())
                        }
                    };
                }
                match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "w-g".into(),
                        "glob".into(),
                        json!({"pattern": "**/report.md"}),
                    )]),
                    Some(_) => {
                        MockReply::Text("已发现两份同名文件，待你确认。".into())
                    }
                }
            }),
        );

        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        let rid = handle
            .create_router_project_session(AgentWorkspace {
                project_id: "proj-u3".into(),
                root: ws,
            })
            .unwrap();
        handle.set_autonomous_drain(true);

        // A creates Disambiguation card, B runs independently and completes first!
        handle
            .submit_router_message(&rid, 64001, "把 report.md 改成新版")
            .unwrap();
        wait_until(
            Duration::from_secs(6),
            || !handle.root_pending_cards(&rid).is_empty(),
            "card A parked",
        );
        handle
            .submit_router_message(&rid, 64002, "顺便查下杭州天气")
            .unwrap();
        wait_until(
            Duration::from_secs(6),
            || {
                !handle.has_busy_session()
                    && handle.chat_history().rows.iter().any(|l| {
                        matches!(l, ChatLine::Assistant { text, .. } if text.contains("杭州今日小雨"))
                    })
            },
            "B completes before A settles",
        );

        let cards = handle.root_pending_cards(&rid);
        assert_eq!(cards.len(), 1);
        let card_owner = cards[0].owner_session_id.clone();
        let card_id = cards[0].card.card_id().to_owned();
        if confirm_variant {
            let PendingCard::Disambiguation { options, .. } = &cards[0].card
            else {
                panic!("expected Disambiguation card");
            };
            let docs_opt = options
                .iter()
                .find(|o| o.label == "docs/report.md")
                .expect("docs option");
            handle
                .apply_card_action(CardAction::ResolveCard {
                    session_id: card_owner,
                    card_id,
                    selection: CardSelection::Disambiguate {
                        object_ids: vec![docs_opt.object_id.clone()],
                    },
                })
                .unwrap();
            wait_until(
                Duration::from_secs(6),
                || {
                    !handle.has_busy_session()
                        && handle.chat_history().rows.iter().any(|l| {
                            matches!(l, ChatLine::Assistant { text, .. } if text.contains("已更新 docs/report.md"))
                        })
                },
                "confirmed A finishes under A",
            );
            assert_eq!(
                std::fs::read_to_string(&docs_report).unwrap(),
                "new-docs"
            );
            assert_eq!(
                std::fs::read_to_string(&archive_report).unwrap(),
                "old-archive"
            );
            assert_eq!(edit_execs.load(Ordering::SeqCst), 1);
        } else {
            let outcome = handle
                .apply_card_action(CardAction::ResolveCard {
                    session_id: card_owner,
                    card_id: card_id.clone(),
                    selection: CardSelection::DenyTool { reason: None },
                })
                .unwrap();
            assert_eq!(
                outcome,
                CardActionOutcome::CardResolved {
                    card_id,
                    resumed: false,
                }
            );
            wait_idle(&handle, &rid, "stop A settled");
            assert!(
                handle.root_pending_cards(&rid).is_empty(),
                "stopped Disambiguation card must clear"
            );
            assert_eq!(
                std::fs::read_to_string(&docs_report).unwrap(),
                "old-docs"
            );
            assert_eq!(
                std::fs::read_to_string(&archive_report).unwrap(),
                "old-archive"
            );
            assert_eq!(edit_execs.load(Ordering::SeqCst), 0);
        }

        // B stays anchored under B; reopening triggers ZERO re-executions!
        let runs_before = edit_execs.load(Ordering::SeqCst);
        drop(handle);
        let reopened =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        reopened.select_session(&rid).unwrap();
        std::thread::sleep(Duration::from_millis(80));
        assert_eq!(edit_execs.load(Ordering::SeqCst), runs_before);
        let h_reopen = reopened.chat_history();
        assert!(h_reopen.rows.iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("杭州今日小雨"))
        }));
    }
}
