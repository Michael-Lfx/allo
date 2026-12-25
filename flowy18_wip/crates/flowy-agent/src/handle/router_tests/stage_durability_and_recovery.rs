use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::MessageSource;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::super::*;

#[test]
fn stage1_crash_between_receipt_and_dispatch_ledger_recovers_and_dedups_while_keeping_two_same_text_dispatches()
 {
    let root = temp_dir("stage1-identity-boundary");
    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "crash-between-receipt-and-ledger"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-crash-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "查深圳天气-fault",
                            "request_id": "req-crash-split-1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "查深圳天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ind-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "查深圳天气",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "改A股报告"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-ask-1".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "请选择要更新的版本",
                            "impact_boundary": "仅修改所选目标",
                            "allow_multi": false,
                            "options": [
                                {"object_id": "opt-a", "label": "版本 A"},
                                {"object_id": "opt-b", "label": "版本 B"}
                            ]
                        }),
                    )]);
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-after-card".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "按用户所选版本 A 更新 A股报告",
                            "request_id": "req-after-card",
                            "mode": "read_only"
                        }),
                    )]);
                }
                return MockReply::Text("ok".into());
            }
            worker_execs_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text(format!("worker-done:{}", req.last_user))
        }),
    );

    // Part A: Inject crash AFTER AcceptanceQueue::accept_strict and BEFORE
    // Engine::record_dispatch_request. Keep autonomous drain off until reopen so
    // we inspect accepted-time recovery prior to execution.
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    let hook_fired = Arc::new(AtomicBool::new(false));
    let hook_fired_c = Arc::clone(&hook_fired);
    handle.set_after_worker_strict_enqueue_before_ledger_hook(Some(Arc::new(
        move |_rid, _wid| {
            hook_fired_c.store(true, Ordering::SeqCst);
            Err("INJECTED_CRASH_BEFORE_LEDGER")
        },
    )));
    handle
        .submit_router_message(
            &router_id,
            20101,
            "crash-between-receipt-and-ledger",
        )
        .unwrap();
    wait_idle(&handle, &router_id, "part A fault injection turn settled");
    assert!(hook_fired.load(Ordering::SeqCst));
    handle.set_after_worker_strict_enqueue_before_ledger_hook(None);
    drop(handle);

    // Cold reopen BEFORE draining or replaying: boot() + AcceptanceQueue must
    // already recover origin_message_id, router_session_id, and DispatchRecord.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let q1_msg_id = format!("submission-{:032x}", 20101_u128);
    let works_after_boot = reopened.child_works(&router_id);
    assert_eq!(works_after_boot.len(), 1, "worker must survive boot");
    let wid_a = works_after_boot[0].work_id.clone();

    let queue = AcceptanceQueue::new(root.to_path_buf());
    let persisted_rcpts: Vec<_> = queue
        .all()
        .unwrap()
        .into_iter()
        .filter(|r| !r.cancelled)
        .collect();
    assert_eq!(persisted_rcpts.len(), 1);
    let rcpt_a = persisted_rcpts[0].clone();
    assert_eq!(
        rcpt_a.router_session_id.as_deref(),
        Some(router_id.as_str())
    );
    assert_eq!(
        rcpt_a.origin_message_id.as_deref(),
        Some(q1_msg_id.as_str())
    );
    assert_eq!(
        rcpt_a.dispatch_request_id.as_deref(),
        Some("req-crash-split-1")
    );

    let eng = lock(&reopened.inner.engine).clone().unwrap();
    let recovered_rec = eng
        .lookup_dispatch_request(&router_id, "req-crash-split-1")
        .expect("boot must reconcile interrupted dispatch ledger entry");
    assert_eq!(recovered_rec.worker_id, wid_a);
    assert_eq!(recovered_rec.receipt_id, rcpt_a.id);
    assert_eq!(
        recovered_rec.origin_message_id.as_deref(),
        Some(q1_msg_id.as_str())
    );

    // Replaying the exact same dispatch_work tool call must deduplicate to
    // (wid_a, rcpt_a.id) and NOT spawn a second worker or receipt.
    let tool = super::router::dispatch_work_tool(
        Arc::downgrade(&reopened.inner),
        router_id.clone(),
    );
    let replay_ctx = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: Some(q1_msg_id),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    let replay_res = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-crash-1".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "brief": "查深圳天气-fault",
                "request_id": "req-crash-split-1",
                "mode": "read_only"
            }),
        },
        replay_ctx.clone(),
    ));
    let replay_val = match replay_res {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected dedup success, got {other:?}")
        }
    };
    assert_eq!(replay_val["deduplicated"].as_bool(), Some(true));
    assert_eq!(replay_val["work_id"].as_str(), Some(wid_a.as_str()));
    assert_eq!(replay_val["receipt_id"].as_str(), Some(rcpt_a.id.as_str()));
    assert_eq!(reopened.child_works(&router_id).len(), 1);

    // Same request_id with changed payload still rejects with IDEMPOTENCY_CONFLICT.
    let conflict_res = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-crash-2".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "brief": "篡改后的不同任务",
                "request_id": "req-crash-split-1",
                "mode": "read_only"
            }),
        },
        replay_ctx,
    ));
    assert!(
        matches!(
            conflict_res,
            flowy_agent_core::ToolExecutionResult::Error { ref code, .. }
                if code == "IDEMPOTENCY_CONFLICT"
        ),
        "payload mismatch on recovered request_id must fail: {conflict_res:?}"
    );

    // Part B1: Replay of the same tool call WITHOUT `request_id` (same
    // (submission_id, call_id)) deduplicates to 1 worker without polluting
    // `SessionRecord::dispatch_requests`.
    let q_noreq_sub = format!("submission-{:032x}", 20102_u128);
    reopened
        .submit_router_message(&router_id, 20102, "no-req-anchor")
        .unwrap();
    wait_idle(&reopened, &router_id, "no-req anchor turn settled");
    let no_req_ctx = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: Some(q_noreq_sub),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };
    let first_no_req = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-same-call".into(),
            name: "dispatch_work".into(),
            arguments: json!({"brief": "无request_id重复调用", "mode": "read_only"}),
        },
        no_req_ctx.clone(),
    ));
    let second_no_req = reopened.inner.runtime.block_on((tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "c-same-call".into(),
            name: "dispatch_work".into(),
            arguments: json!({"brief": "无request_id重复调用", "mode": "read_only"}),
        },
        no_req_ctx,
    ));
    let v1 = match first_no_req {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("first no-req failed: {other:?}")
        }
    };
    let v2 = match second_no_req {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("second no-req failed: {other:?}")
        }
    };
    assert_eq!(v1["deduplicated"].as_bool(), Some(false));
    assert_eq!(v2["deduplicated"].as_bool(), Some(true));
    assert_eq!(v1["work_id"], v2["work_id"]);
    assert_eq!(v1["receipt_id"], v2["receipt_id"]);
    assert!(
        eng.session(&router_id)
            .unwrap()
            .dispatch_requests
            .keys()
            .all(|k| k == "req-crash-split-1"),
        "omitting request_id must not pollute SessionRecord::dispatch_requests"
    );

    // Part B2: Drain Part A/B1 receipts, then submit TWO independent turns with
    // identical text `"查深圳天气"` (20103 & 20104) -> BOTH must run cleanly
    // with distinct Worker sessions, distinct receipts/attempts/submissions,
    // and matching origin_message_id attribution in persisted SessionRecord.
    reopened.set_autonomous_drain(true);
    let before_same_text = reopened.child_works(&router_id).len();
    reopened
        .submit_router_message(&router_id, 20103, "查深圳天气")
        .unwrap();
    wait_idle(&reopened, &router_id, "first same-text dispatch");
    reopened
        .submit_router_message(&router_id, 20104, "查深圳天气")
        .unwrap();
    wait_idle(&reopened, &router_id, "second same-text dispatch");

    let q3_origin = format!("submission-{:032x}", 20103_u128);
    let q4_origin = format!("submission-{:032x}", 20104_u128);
    wait_until(
        Duration::from_secs(5),
        || {
            let eng = lock(&reopened.inner.engine).clone().unwrap();
            let children = eng.child_sessions(&router_id);
            let has_q3 = children.iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q3_origin.as_str())
                        && a.attempt_id.is_some()
                        && a.receipt_id.is_some()
                })
            });
            let has_q4 = children.iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q4_origin.as_str())
                        && a.attempt_id.is_some()
                        && a.receipt_id.is_some()
                })
            });
            has_q3 && has_q4 && !reopened.has_busy_session()
        },
        "both independent same-text workers completed with distinct origin attribution",
    );
    assert_eq!(reopened.child_works(&router_id).len(), before_same_text + 2);

    // Part C: CardResume preserves original question `origin_message_id`.
    let q5_origin = format!("submission-{:032x}", 20105_u128);
    reopened
        .submit_router_message(&router_id, 20105, "改A股报告")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.root_pending_cards(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "disambiguation card parked on Q5",
    );
    let router_rec_parked = eng.session(&router_id).unwrap();
    let card_id = router_rec_parked.pending_cards[0].card_id().to_owned();
    assert_eq!(
        router_rec_parked
            .card_origins
            .get(&card_id)
            .map(String::as_str),
        Some(q5_origin.as_str()),
        "parked card must preserve Q5 origin_message_id"
    );
    reopened
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id,
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-a".into()],
            },
        })
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            eng.child_sessions(&router_id).iter().any(|c| {
                c.submission_attributions.values().any(|a| {
                    a.origin_message_id.as_deref() == Some(q5_origin.as_str())
                        && !c.submission_outcomes.is_empty()
                })
            })
        },
        "worker dispatched after CardResume retains original Q5 origin_message_id",
    );
}

#[test]
fn stage2_card_suspension_red_error_suppression_single_batch_dedup_and_crash_resume()
 {
    let root = temp_dir("stage2-card-resume");
    let gate = PromptGate::new();
    let dispatched_after_ask = Arc::new(AtomicUsize::new(0));
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let worker_execs_c = Arc::clone(&worker_execs);
    let ask_opening =
        "我先确认一下报告的侧重，然后再派 Worker 去抓取当日行情数据。";

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "帮我写一份今日A股报告"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        ask_opening.to_owned(),
                        vec![
                            (
                                "c-ask-2".into(),
                                "ask_user_choice".into(),
                                json!({
                                    "prompt": "请选择报告侧重",
                                    "impact_boundary": "仅按所选方向生成",
                                    "allow_multi": false,
                                    "options": [
                                        {"object_id": "focus-idx", "label": "大盘指数与资金"},
                                        {"object_id": "focus-sec", "label": "板块轮动"}
                                    ]
                                }),
                            ),
                            (
                                "c-disp-blocked".into(),
                                "dispatch_work".into(),
                                json!({
                                    "brief": "挂起时同一批禁止派发",
                                    "mode": "read_only"
                                }),
                            ),
                        ],
                    );
                }
                if req.last_user.contains("[CardChoiceConfirmed]")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-after-card-ok".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "抓取当日行情并生成A股报告",
                            "request_id": "req-stage2-ashare",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user == "真实工具报错测试"
                    && req.last_tool_result.is_none()
                {
                    // Invalid args -> PreToolDecision::Deny -> genuine tool error
                    return MockReply::ToolCalls(vec![(
                        "c-bad-ask".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "",
                            "options": []
                        }),
                    )]);
                }
                if req.last_user == "同文独立回复测试-1"
                    || req.last_user == "同文独立回复测试-2"
                {
                    return MockReply::Text("好的，没问题".into());
                }
                return MockReply::Text("ok".into());
            }
            worker_execs_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("worker-ashare-done".into())
        }),
    );

    // Part A: Same-turn text + [ask_user_choice, dispatch_work] suspends:
    // - 0 child works dispatched in the suspended batch
    // - 0 red ToolResult(is_error: true) for USER_CHOICE_REQUIRED in live or rebuild
    // - streamed opening assistant text emitted strictly ONCE (not duplicated!)
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 20201, "帮我写一份今日A股报告")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.session_status(&router_id).is_busy()
        },
        "A-share clarification card parked cleanly",
    );
    assert_eq!(dispatched_after_ask.load(Ordering::SeqCst), 0);
    assert_eq!(
        handle.child_works(&router_id).len(),
        0,
        "suspended ask_user_choice batch must launch zero downstream dispatches"
    );
    let live_lines = handle.session_lines(&router_id);
    let red_ctrl_errors = live_lines
        .iter()
        .filter(|l| {
            matches!(
                l,
                ChatLine::ToolResult { text, is_error: true, .. }
                    if text.contains("USER_CHOICE_REQUIRED")
                        || text.contains("TOOL_APPROVAL_REQUIRED")
            )
        })
        .count();
    assert_eq!(
        red_ctrl_errors, 0,
        "suspension control signal must not render as red error in main feed: {live_lines:?}"
    );
    let opening_count = live_lines
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == ask_opening))
        .count();
    assert_eq!(
        opening_count, 1,
        "streamed assistant message before card suspend must not duplicate: {live_lines:?}"
    );

    // Part B: Double-click guard + crash between card removal & resume submit.
    let card_id = handle.root_pending_cards(&router_id)[0]
        .card
        .card_id()
        .to_owned();
    // Inject crash before resume submit (after card removal / resolution checkpoint).
    handle.set_before_card_resume_submit_hook(Some(Arc::new(|_s, _c| {
        Err("INJECTED_CRASH_BEFORE_CARD_RESUME")
    })));
    let crashed_res = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec!["focus-idx".into()],
        },
    });
    assert_eq!(crashed_res, Err("INJECTED_CRASH_BEFORE_CARD_RESUME"));
    // Second rapid click while removed/pending must NOT resume twice.
    let dup_click = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id,
        selection: CardSelection::Disambiguate {
            object_ids: vec!["focus-sec".into()],
        },
    });
    assert!(dup_click.is_err(), "duplicate click must be rejected");
    // Keep the injected crash active until the old runtime exits; background retries must not commit the choice.
    drop(handle);

    // First reopen WITHOUT key/turns enabled -> clickable card MUST be preserved!
    let offline_reopened =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    assert_eq!(
        offline_reopened.root_pending_cards(&router_id).len(),
        1,
        "crash before resume commit must restore clickable card when turns are unavailable"
    );
    drop(offline_reopened);

    // Simulate second crash with same selection, then reopen WITH server enabled ->
    // original selection recovers and runs Worker cleanly ONCE!
    let live_reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    live_reopened.set_autonomous_drain(true);
    let card_id2 = live_reopened.root_pending_cards(&router_id)[0]
        .card
        .card_id()
        .to_owned();
    live_reopened.set_before_card_resume_submit_hook(Some(Arc::new(
        |_s, _c| Err("INJECTED_CRASH_BEFORE_CARD_RESUME"),
    )));
    let second_crash =
        live_reopened.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id2,
            selection: CardSelection::Disambiguate {
                object_ids: vec!["focus-idx".into()],
            },
        });
    assert_eq!(second_crash, Err("INJECTED_CRASH_BEFORE_CARD_RESUME"));
    drop(live_reopened);

    let recovered =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    recovered.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            !recovered.child_works(&router_id).is_empty()
                && worker_execs.load(Ordering::SeqCst) == 1
                && !recovered.has_busy_session()
        },
        "saved disambiguation choice auto-resumes and finishes Worker once after crash",
    );
    assert_eq!(
        worker_execs.load(Ordering::SeqCst),
        1,
        "recovered card selection must execute Worker strictly once"
    );

    // Cold UI index removal check: control signal must stay folded (`is_error == false`)
    // and opening assistant bubble must still appear once after history rebuild.
    drop(recovered);
    let _ = std::fs::remove_file(root.join("ui").join("index.json"));
    let recovered =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let rebuilt_lines = recovered.session_lines(&router_id);
    assert_eq!(
        rebuilt_lines
            .iter()
            .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == ask_opening))
            .count(),
        1
    );
    assert_eq!(
        rebuilt_lines
            .iter()
            .filter(|l| matches!(l, ChatLine::ToolResult { text, is_error: true, .. } if text.contains("USER_CHOICE_REQUIRED")))
            .count(),
        0
    );

    // Part C: Genuine tool error (`INVALID_ARGS`) MUST still surface as `is_error: true`,
    // and two independent turns returning identical text must BOTH keep their bubbles!
    recovered
        .submit_router_message(&router_id, 20202, "真实工具报错测试")
        .unwrap();
    wait_idle(&recovered, &router_id, "real tool error settled");
    let after_err_lines = recovered.session_lines(&router_id);
    assert!(
        after_err_lines.iter().any(|l| matches!(
            l,
            ChatLine::ToolResult { text, is_error: true, .. }
                if text.contains("INVALID_ARGS")
        )),
        "real tool errors must remain visible: {after_err_lines:?}"
    );

    recovered
        .submit_router_message(&router_id, 20203, "同文独立回复测试-1")
        .unwrap();
    wait_idle(&recovered, &router_id, "independent same-text 1");
    recovered
        .submit_router_message(&router_id, 20204, "同文独立回复测试-2")
        .unwrap();
    wait_idle(&recovered, &router_id, "independent same-text 2");
    let final_lines = recovered.session_lines(&router_id);
    let same_text_bubbles = final_lines
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text == "好的，没问题"))
        .count();
    assert_eq!(
        same_text_bubbles, 2,
        "two independent identical assistant messages must both be kept: {final_lines:?}"
    );
}

#[test]
fn stage2_tool_approval_crash_preserves_card_and_revalidates_auth() {
    let root = temp_dir("stage2-tool-approval-crash");
    let sessions = root.join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(
        sessions.join("history.json"),
        serde_json::json!({
            "active": "r-auth",
            "sessions": [
                {
                    "id": "r-auth",
                    "title": "Auth Router",
                    "titled": true,
                    "updated_at": 100,
                    "role": "router",
                    "messages": [{
                        "id": "u-1",
                        "role": "user",
                        "content": [{"type": "text", "text": "执行扩展工具"}],
                        "source": {"kind": "user"}
                    }]
                },
                {
                    "id": "w-auth",
                    "title": "Auth Worker",
                    "titled": true,
                    "updated_at": 110,
                    "role": "worker",
                    "root_session_id": "r-auth",
                    "status": {"kind": "waiting_for_user"},
                    "pending_cards": [{
                        "kind": "tool_approval",
                        "card_id": "card-tool-1",
                        "created_at_ms": 110,
                        "tool_name": "custom_ext_write",
                        "target_summary": "remote endpoint",
                        "args_hash": "hash-ext-1",
                        "risk_reason": "mutating extension call",
                        "command_preview": "custom_ext_write()"
                    }],
                    "messages": [{
                        "id": "u-w1",
                        "role": "user",
                        "content": [{"type": "text", "text": "run extension"}],
                        "source": {"kind": "user"}
                    }]
                }
            ]
        })
        .to_string(),
    )
    .unwrap();

    let prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let prompts_c = Arc::clone(&prompts);
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            prompts_c.lock().unwrap().push(req.last_user.clone());
            MockReply::Text("revalidated".into())
        }),
    );

    let h1 = AgentHandle::with_config(root.to_path_buf(), server.config());
    h1.set_before_card_resume_submit_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_BEFORE_TOOL_RESUME")
    })));
    let crash = h1.apply_card_action(CardAction::ResolveCard {
        session_id: "w-auth".into(),
        card_id: "card-tool-1".into(),
        selection: CardSelection::ApproveTool {
            args_hash: "hash-ext-1".into(),
        },
    });
    assert_eq!(crash, Err("INJECTED_CRASH_BEFORE_TOOL_RESUME"));
    drop(h1);

    // Offline reopen restores clickable ToolApproval card rather than losing or auto-running it.
    let offline =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    assert_eq!(offline.root_pending_cards("r-auth").len(), 1);
    drop(offline);

    // Simulate second crash with online config, then reopen WITH server enabled:
    // ToolApproval MUST NOT auto-execute without re-checking auth; it restores the card
    // and upon click enforces missing provider approval binding (`[ApprovalInvalidated]`).
    let h2 = AgentHandle::with_config(root.to_path_buf(), server.config());
    h2.set_before_card_resume_submit_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_BEFORE_TOOL_RESUME")
    })));
    let _ = h2.apply_card_action(CardAction::ResolveCard {
        session_id: "w-auth".into(),
        card_id: "card-tool-1".into(),
        selection: CardSelection::ApproveTool {
            args_hash: "hash-ext-1".into(),
        },
    });
    drop(h2);

    let online = AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(online.root_pending_cards("r-auth").len(), 1);
    assert!(
        prompts.lock().unwrap().is_empty(),
        "ToolApproval must never auto-resume bypassing auth check after crash"
    );
    online
        .apply_card_action(CardAction::ResolveCard {
            session_id: "w-auth".into(),
            card_id: "card-tool-1".into(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-ext-1".into(),
            },
        })
        .unwrap();
    wait_idle(&online, "w-auth", "tool approval revalidation finished");
    let seen = prompts.lock().unwrap().clone();
    assert!(
        seen.iter().any(|p| p.contains("[ApprovalInvalidated]")
            && p.contains("provider approval missing or runtime restarted")),
        "post-restart provider approval must fail-closed through original auth check: {seen:?}"
    );
}

#[test]
fn stage3_deterministic_failure_settles_dead_immediately_without_backoff_or_manual_retry()
 {
    use std::sync::atomic::AtomicUsize;

    let cases: [(&str, u16, &str); 4] = [
        (
            "500-moderation",
            500,
            "data_inspection_failed: inappropriate input",
        ),
        ("401-auth", 401, "invalid_api_key"),
        (
            "403-quota",
            403,
            "insufficient_quota: credit balance exhausted",
        ),
        (
            "invalid-args",
            400,
            "INVALID_ARGS: missing required field `city`",
        ),
    ];

    for (label, status, msg) in cases {
        let root = temp_dir(&format!("stage3-det-{label}"));
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let msg_owned = msg.to_owned();
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if req.tool_names.iter().any(|n| n == "query_work_status") {
                    return MockReply::Text("ok".into());
                }
                calls_c.fetch_add(1, Ordering::SeqCst);
                MockReply::HttpStatus(status, msg_owned.clone())
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        let wid = handle.create_home_session().unwrap();
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let receipt = queue
            .accept_strict(&wid, label, Some(label), now_ms())
            .unwrap();
        handle.set_autonomous_drain(true);

        wait_until(
            Duration::from_secs(5),
            || {
                handle.receipt_state(&receipt.id) == Some(ReceiptState::Dead)
                    && !handle.has_busy_session()
            },
            &format!("deterministic failure settled for {label}"),
        );

        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{label}: deterministic failure must execute strictly once"
        );
        let final_rcpt = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            final_rcpt.attempts, 1,
            "{label}: deterministic failure must not burn retry budget"
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Dead),
            "{label}: deterministic failure must settle Dead immediately instead of Retrying"
        );
        assert!(
            handle
                .apply_card_action(CardAction::RetryDeadReceipt {
                    receipt_id: receipt.id,
                })
                .is_err(),
            "{label}: manual RetryDeadReceipt must refuse blind replay of deterministic failure"
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "{label}: blocked manual retry must not invoke provider again"
        );
    }
}

#[test]
fn stage3_prestart_storage_failure_rolls_back_unstarted_attempt_with_bounded_backoff_and_exact_execution_count()
 {
    use std::sync::atomic::AtomicUsize;

    // Part A: Standard Home non-assignment receipt hits a deterministic
    // pre-start storage failure AFTER `queue.take` + `queue.bind` and BEFORE
    // engine start (`started=false`, `notice.session_storage_failed`).
    // Must roll back the unstarted attempt (`1 -> 0`) with bounded backoff,
    // keep model calls at 0, and once storage recovers run real HTTP 401 once
    // (`calls == 1`, `attempts == 1`, `Dead`, manual retry blocked).
    {
        let root = temp_dir("stage3-prestart-storage-a");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if req.tool_names.iter().any(|n| n == "query_work_status") {
                    return MockReply::Text("ok".into());
                }
                calls_c.fetch_add(1, Ordering::SeqCst);
                MockReply::HttpStatus(401, "invalid_api_key".into())
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        handle.set_accepted_release_base_ms_for_test(40);
        let wid = handle.create_home_session().unwrap();
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let receipt = queue
            .accept_strict(
                &wid,
                "401-after-prestart-fault",
                Some("prestart-a"),
                now_ms(),
            )
            .unwrap();

        let state_for_hook = Arc::clone(&handle.inner.state);
        let injected = Arc::new(AtomicBool::new(false));
        let injected_c = Arc::clone(&injected);
        handle.set_before_accepted_submit_hook(Some(Arc::new(move |_sid| {
            if !injected_c.swap(true, Ordering::SeqCst) {
                *lock(&state_for_hook.load_failed) = true;
            }
        })));

        let prestart_err = handle.run_accepted_once();
        assert!(matches!(prestart_err, Err("notice.session_storage_failed")));
        assert!(injected.load(Ordering::SeqCst));
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "pre-start storage failure must not invoke the model"
        );
        let after_rollback = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            after_rollback.attempts, 0,
            "unstarted pre-start storage failure must roll back attempt count 1 -> 0"
        );
        assert!(after_rollback.lease.is_none());
        assert!(after_rollback.submission_id.is_none());
        assert!(after_rollback.taken_at_ms.is_none());
        let avail_ms = after_rollback
            .available_at_ms
            .expect("pre-start storage rollback must enforce bounded backoff");
        assert!(
            queue
                .pending_at(avail_ms.saturating_sub(1))
                .unwrap()
                .is_empty(),
            "receipt must not be claimable before bounded backoff elapses"
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Queued)
        );

        handle.set_before_accepted_submit_hook(None);
        *lock(&handle.inner.state.load_failed) = false;
        handle.set_autonomous_drain(true);

        wait_until(
            Duration::from_secs(5),
            || {
                handle.receipt_state(&receipt.id) == Some(ReceiptState::Dead)
                    && !handle.has_busy_session()
            },
            "recovered receipt runs real HTTP 401 and settles Dead",
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let final_rcpt = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            final_rcpt.attempts, 1,
            "final attempts must reflect only the single real execution"
        );
        assert!(
            handle
                .apply_card_action(CardAction::RetryDeadReceipt {
                    receipt_id: receipt.id,
                })
                .is_err(),
            "manual retry must remain blocked for deterministic 401 failure"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    // Part B: A prior real transient failure (`attempts == 1`) must NEVER be
    // reset to 0 when the next claim fails pre-start (`2 -> 1`, staying
    // `Retrying`), and the subsequent real execution must finish at
    // `calls == 2, attempts == 2, Dead`.
    {
        #[derive(Clone, Debug, Default)]
        struct PrestartHookTrace {
            claim1_attempts: u32,
            claim1_calls: usize,
            claim1_taken_at_ms: Option<u64>,
            claim1_attempt_id: Option<String>,
            claim2_attempts: u32,
            claim2_calls: usize,
            claim2_taken_at_ms: Option<u64>,
            claim2_attempt_id: Option<String>,
            claim2_saw_retrying_update: bool,
        }

        fn wait_with_diag(
            timeout: Duration,
            mut cond: impl FnMut() -> bool,
            what: &str,
            diag: impl Fn() -> String,
        ) {
            let effective = super::common::effective_wait_timeout(timeout);
            let deadline = std::time::Instant::now() + effective;
            while std::time::Instant::now() < deadline {
                if cond() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            panic!(
                "timed out waiting for: {what} (after {effective:?}); {}",
                diag()
            );
        }

        let root = temp_dir("stage3-prestart-storage-b");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if req.tool_names.iter().any(|n| n == "query_work_status") {
                    return MockReply::Text("ok".into());
                }
                let n = calls_c.fetch_add(1, Ordering::SeqCst) + 1;
                if n == 1 {
                    MockReply::HttpStatus(
                        503,
                        "service temporarily unavailable".into(),
                    )
                } else {
                    MockReply::HttpStatus(401, "invalid_api_key".into())
                }
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        handle.set_accepted_release_base_ms_for_test(25);
        let wid = handle.create_home_session().unwrap();
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let receipt = queue
            .accept_strict(
                &wid,
                "503-then-prestart-then-401",
                Some("prestart-b"),
                now_ms(),
            )
            .unwrap();

        let hook_calls = Arc::new(AtomicUsize::new(0));
        let hook_calls_c = Arc::clone(&hook_calls);
        let prestart_injected = Arc::new(AtomicBool::new(false));
        let prestart_injected_c = Arc::clone(&prestart_injected);
        let hook_trace = Arc::new(Mutex::new(PrestartHookTrace::default()));
        let hook_trace_c = Arc::clone(&hook_trace);
        let state_for_hook = Arc::clone(&handle.inner.state);
        let queue_for_hook = AcceptanceQueue::new(root.to_path_buf());
        let rid_for_hook = receipt.id.clone();
        let calls_for_hook = Arc::clone(&calls);

        let receipt_diag = || -> String {
            let now = now_ms();
            let load_failed = *lock(&handle.inner.state.load_failed);
            let snap = queue.get(&receipt.id).ok().flatten();
            let receipt_summary = match snap {
                Some(r) => format!(
                    "id={}, state={:?}, attempts={}, taken_at_ms={:?}, lease={:?}, submission_id={:?}, available_at_ms={:?}, dead={}, cancelled={}, last_attempt_id={:?}, failure_class={:?}, last_error={:?}",
                    r.id,
                    r.state_at(now),
                    r.attempts,
                    r.taken_at_ms,
                    r.lease,
                    r.submission_id,
                    r.available_at_ms,
                    r.dead,
                    r.cancelled,
                    r.last_attempt_id,
                    r.failure_class,
                    r.last_error,
                ),
                None => format!("id={}, missing", receipt.id),
            };
            format!(
                "calls={}, hook_calls={}, prestart_injected={}, busy={}, autonomous_drain={}, load_failed={load_failed}, receipt=({receipt_summary})",
                calls.load(Ordering::SeqCst),
                hook_calls.load(Ordering::SeqCst),
                prestart_injected.load(Ordering::SeqCst),
                handle.has_busy_session(),
                handle.autonomous_drain(),
            )
        };

        // Drive Part B through the actual `autonomous_drain` -> `turn_settlement`
        // (`finish_accepted_if_owned`) path:
        // - Claim #1 runs real HTTP 503 (1 model call) and settles to real `Retrying` (`attempts == 1`).
        // - Claim #2 (`attempts: 1 -> 2`) injects a pre-start storage failure before submit and
        //   pauses `autonomous_drain` so claim #3 cannot race ahead before we inspect `2 -> 1`.
        handle.set_before_accepted_submit_hook(Some(Arc::new(move |_sid| {
            let seq = hook_calls_c.fetch_add(1, Ordering::SeqCst) + 1;
            let snap = queue_for_hook.get(&rid_for_hook).ok().flatten();
            let current_calls = calls_for_hook.load(Ordering::SeqCst);
            if seq == 1 {
                let mut trace = lock(&hook_trace_c);
                trace.claim1_attempts = snap.as_ref().map_or(0, |r| r.attempts);
                trace.claim1_calls = current_calls;
                trace.claim1_taken_at_ms =
                    snap.as_ref().and_then(|r| r.taken_at_ms);
                trace.claim1_attempt_id = snap.and_then(|r| r.last_attempt_id);
                drop(trace);
            } else if seq == 2 {
                let saw_retrying =
                    lock(&state_for_hook.updates).iter().any(|update| {
                        matches!(
                            update,
                            AgentUpdate::Receipt {
                                id,
                                state: ReceiptState::Retrying,
                            } if id.as_str() == rid_for_hook.as_str()
                        )
                    });
                let mut trace = lock(&hook_trace_c);
                trace.claim2_attempts = snap.as_ref().map_or(0, |r| r.attempts);
                trace.claim2_calls = current_calls;
                trace.claim2_taken_at_ms =
                    snap.as_ref().and_then(|r| r.taken_at_ms);
                trace.claim2_attempt_id = snap.and_then(|r| r.last_attempt_id);
                trace.claim2_saw_retrying_update = saw_retrying;
                drop(trace);
                state_for_hook
                    .autonomous_drain
                    .store(false, Ordering::Release);
                *lock(&state_for_hook.load_failed) = true;
                prestart_injected_c.store(true, Ordering::SeqCst);
            }
        })));
        handle.set_autonomous_drain(true);

        wait_with_diag(
            Duration::from_secs(5),
            || {
                prestart_injected.load(Ordering::SeqCst)
                    && queue
                        .get(&receipt.id)
                        .ok()
                        .flatten()
                        .is_some_and(|r| r.lease.is_none())
                    && !handle.has_busy_session()
            },
            "attempt 1 transient 503 settled as Retrying and claim #2 pre-start rollback finished",
            receipt_diag,
        );

        let trace = lock(&hook_trace).clone();
        assert_eq!(
            trace.claim1_attempts,
            1,
            "claim #1 must start at attempts == 1; trace={trace:?}; {}",
            receipt_diag()
        );
        assert_eq!(
            trace.claim1_calls,
            0,
            "claim #1 must precede the first model call; trace={trace:?}; {}",
            receipt_diag()
        );
        assert!(
            trace.claim1_taken_at_ms.is_some()
                && trace.claim1_attempt_id.is_some(),
            "claim #1 must record taken_at_ms and attempt_id; trace={trace:?}; {}",
            receipt_diag()
        );
        assert!(
            trace.claim2_saw_retrying_update,
            "attempt 1 transient 503 must settle through real Retrying before claim #2; trace={trace:?}; {}",
            receipt_diag()
        );
        assert_eq!(
            trace.claim2_calls,
            1,
            "attempt 1 transient 503 must invoke the model strictly once before claim #2; trace={trace:?}; {}",
            receipt_diag()
        );
        assert_eq!(
            trace.claim2_attempts,
            2,
            "claim #2 must increment attempts 1 -> 2 before pre-start rollback; trace={trace:?}; {}",
            receipt_diag()
        );
        assert!(
            trace.claim2_attempt_id.is_some()
                && trace.claim2_attempt_id != trace.claim1_attempt_id,
            "claim #2 must carry a fresh attempt_id after attempt 1 released; trace={trace:?}; {}",
            receipt_diag()
        );
        assert_eq!(
            trace.claim2_taken_at_ms,
            trace.claim1_taken_at_ms,
            "claim #2 must preserve original taken_at_ms; trace={trace:?}; {}",
            receipt_diag()
        );

        assert_eq!(
            hook_calls.load(Ordering::SeqCst),
            2,
            "paused autonomous drain must not race ahead to claim #3; {}",
            receipt_diag()
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            1,
            "pre-start failure on retry must not invoke the model; {}",
            receipt_diag()
        );
        let after_prestart_retry = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            after_prestart_retry.attempts,
            1,
            "rolling back claim #2 must preserve prior real attempt count (1), never reset to 0; {}",
            receipt_diag()
        );
        assert!(
            after_prestart_retry.taken_at_ms.is_some(),
            "rollback after prior real attempt must preserve taken_at_ms; {}",
            receipt_diag()
        );
        assert_eq!(
            after_prestart_retry.taken_at_ms,
            trace.claim1_taken_at_ms,
            "rollback after prior real attempt must keep claim #1 taken_at_ms; {}",
            receipt_diag()
        );
        assert!(
            after_prestart_retry.lease.is_none(),
            "rolled-back claim #2 must clear lease; {}",
            receipt_diag()
        );
        assert!(
            after_prestart_retry.submission_id.is_none(),
            "rolled-back claim #2 must clear submission_id; {}",
            receipt_diag()
        );
        let retry_avail_ms = after_prestart_retry
            .available_at_ms
            .unwrap_or_else(|| {
                panic!(
                    "rollback after prior real attempt must keep bounded backoff; {}",
                    receipt_diag()
                )
            });
        assert!(
            queue
                .pending_at(retry_avail_ms.saturating_sub(1))
                .unwrap()
                .is_empty(),
            "rolled-back receipt must stay unclaimable before bounded backoff elapses; {}",
            receipt_diag()
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Retrying),
            "rolled-back claim #2 must stay Retrying; {}",
            receipt_diag()
        );

        handle.set_before_accepted_submit_hook(None);
        *lock(&handle.inner.state.load_failed) = false;
        handle.set_autonomous_drain(true);

        wait_with_diag(
            Duration::from_secs(5),
            || {
                handle.receipt_state(&receipt.id) == Some(ReceiptState::Dead)
                    && !handle.has_busy_session()
            },
            "attempt 2 deterministic 401 settled Dead",
            receipt_diag,
        );
        assert_eq!(
            calls.load(Ordering::SeqCst),
            2,
            "final deterministic 401 must bring total model calls to 2; {}",
            receipt_diag()
        );
        let final_rcpt = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            final_rcpt.attempts,
            2,
            "final attempts must reflect the 2 real executions; {}",
            receipt_diag()
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Dead),
            "attempt 2 deterministic 401 must settle Dead; {}",
            receipt_diag()
        );
    }

    // Part C: Persistent pre-start storage failure must stay bounded (never
    // infinite): rollbacks 1..=3 preserve `attempts == 0` with bounded backoff,
    // and failure #4 exceeds the rollback cap and burns durable attempt budget
    // (`attempts == 1`, `Retrying`, `calls == 0`).
    {
        let root = temp_dir("stage3-prestart-storage-c");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_c = Arc::clone(&calls);
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, _g| {
                if req.tool_names.iter().any(|n| n == "query_work_status") {
                    return MockReply::Text("ok".into());
                }
                calls_c.fetch_add(1, Ordering::SeqCst);
                MockReply::Text("unexpected".into())
            }),
        );
        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        handle.set_accepted_release_base_ms_for_test(10);
        let wid = handle.create_home_session().unwrap();
        let queue = AcceptanceQueue::new(root.to_path_buf());
        let receipt = queue
            .accept_strict(
                &wid,
                "persistent-prestart-fault",
                Some("prestart-c"),
                now_ms(),
            )
            .unwrap();

        let state_for_hook = Arc::clone(&handle.inner.state);
        handle.set_before_accepted_submit_hook(Some(Arc::new(move |_sid| {
            *lock(&state_for_hook.load_failed) = true;
        })));

        for round in 1..=3_u32 {
            *lock(&handle.inner.state.load_failed) = false;
            assert!(
                matches!(
                    handle.run_accepted_once(),
                    Err("notice.session_storage_failed")
                ),
                "round {round} must fail pre-start"
            );
            let snap = queue.get(&receipt.id).unwrap().unwrap();
            assert_eq!(
                snap.attempts, 0,
                "round {round} within cap must roll back unstarted attempt to 0"
            );
            assert!(snap.lease.is_none());
            let avail_ms = snap
                .available_at_ms
                .expect("rolled-back receipt must carry bounded backoff");
            assert!(
                queue
                    .pending_at(avail_ms.saturating_sub(1))
                    .unwrap()
                    .is_empty(),
                "round {round} must not busy-loop before backoff deadline"
            );
            wait_until(
                Duration::from_secs(2),
                || now_ms() >= avail_ms,
                &format!("round {round} bounded backoff elapsed"),
            );
        }

        *lock(&handle.inner.state.load_failed) = false;
        assert!(matches!(
            handle.run_accepted_once(),
            Err("notice.session_storage_failed")
        ));
        let after_cap = queue.get(&receipt.id).unwrap().unwrap();
        assert_eq!(
            after_cap.attempts, 1,
            "exceeding rollback cap must burn durable attempt budget so persistent faults terminate"
        );
        assert_eq!(
            handle.receipt_state(&receipt.id),
            Some(ReceiptState::Retrying)
        );
        assert!(after_cap.available_at_ms.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}

#[test]
fn stage3_mutating_timeout_verifies_first_blocks_blind_replay_and_reuses_delivery_retry()
 {
    use std::sync::atomic::AtomicUsize;

    // Part A (§6.4 #3): External mutating tool commits write_count == 1 and
    // times out -> response lost -> automatic retry, manual retry, and reopen
    // must keep actual write_count == 1 when remote outcome remains unknown.
    let root = temp_dir("stage3-ext-timeout-guard");
    let ext_writes = Arc::new(AtomicUsize::new(0));
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                return MockReply::Text("ok".into());
            }
            if req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "call-ext-1".into(),
                    "ext_write_record".into(),
                    json!({"id": "rec-42"}),
                )]);
            }
            MockReply::HttpStatus(
                504,
                "gateway timeout after upstream call".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    let wid = handle.create_home_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict(&wid, "execute ext write", Some("req-ext-1"), now_ms())
        .unwrap();

    handle.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            matches!(
                handle.receipt_state(&receipt.id),
                Some(ReceiptState::Dead)
            ) && !handle.has_busy_session()
        },
        "mutating timeout receipt must stop retrying and settle Dead/needs_verification",
    );
    assert_eq!(
        ext_writes.load(Ordering::SeqCst),
        1,
        "timeout after mutating external write must NEVER auto-replay write_count -> 2"
    );

    let manual_retry = handle.apply_card_action(CardAction::RetryDeadReceipt {
        receipt_id: receipt.id.clone(),
    });
    assert!(
        manual_retry.is_err(),
        "manual RetryDeadReceipt must reject unverified mutating effect: {manual_retry:?}"
    );
    assert_eq!(ext_writes.load(Ordering::SeqCst), 1);
    drop(handle);

    // Restart with autonomous_drain enabled + re-registered provider: still
    // keeps needs_verification and refuses duplicate execution across restarts.
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    reopened.set_autonomous_drain(true);
    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(
        reopened.receipt_state(&receipt.id),
        Some(ReceiptState::Dead),
        "reopened handle must keep unverified mutating receipt Dead"
    );
    assert!(
        reopened
            .apply_card_action(CardAction::RetryDeadReceipt {
                receipt_id: receipt.id,
            })
            .is_err()
    );
    assert_eq!(
        ext_writes.load(Ordering::SeqCst),
        1,
        "post-restart manual retry must still keep actual write count at 1"
    );
    drop(reopened);

    // Part B: Dead receipt bound to an already-committed DeliveryCommit MUST
    // reuse retry_delivery instead of re-queueing an LLM turn!
    let root_deliv = temp_dir("stage3-reuse-delivery-retry");
    let llm_calls = Arc::new(AtomicUsize::new(0));
    let llm_calls_c = Arc::clone(&llm_calls);
    let server_deliv = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |_req, _g| {
            llm_calls_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("should not rerun LLM".into())
        }),
    );
    let h_deliv = AgentHandle::with_config(
        root_deliv.to_path_buf(),
        server_deliv.config(),
    );
    let sid = h_deliv.create_home_session().unwrap();
    let sub_id = format!("submission-{:032x}", 30301_u128);
    let store = h_deliv.artifact_store().unwrap();
    let out_dir = root_deliv.0.join("out");
    std::fs::create_dir_all(&out_dir).unwrap();
    std::fs::write(out_dir.join("weather.md"), "# weather output\n").unwrap();
    let art_rec = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: out_dir,
            relative_path: "weather.md".into(),
            source_relative_path: "weather.md".into(),
            conversation_import: false,
            session_id: sid.clone(),
            submission_id: sub_id.clone(),
            tool_call_id: "call-deliv-1".into(),
            delivery_key: "weather".into(),
            display_name: None,
            origin: SessionOrigin::Home,
        })
        .unwrap();
    drop(h_deliv);

    let mut idx =
        flowy_agent_core::SessionIndex::load(root_deliv.0.as_path()).unwrap();
    {
        let rec = idx.get_mut(&sid).unwrap();
        rec.status = TurnState::Idle;
        rec.messages.push(flowy_agent_core::Message {
            id: sub_id.clone(),
            role: Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("make report")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.delivery_commits.push(flowy_agent_core::DeliveryCommit {
            session_id: sid.clone(),
            submission_id: sub_id.clone(),
            artifact_ids: vec![art_rec.artifact_id],
            completed_successfully: true,
            committed_at_ms: 1,
            origin: SessionOrigin::Home,
            origin_title_snapshot: "Home".into(),
            dependency: None,
        });
    }
    idx.save(root_deliv.0.as_path()).unwrap();
    let q_deliv = AcceptanceQueue::new(root_deliv.to_path_buf());
    let dead_rcpt = q_deliv
        .accept_strict(&sid, "make report", Some("req-deliv"), now_ms())
        .unwrap();
    let claimed = q_deliv
        .take(&dead_rcpt.id, "att-d1", now_ms(), 5_000)
        .unwrap()
        .unwrap();
    q_deliv
        .bind(&dead_rcpt.id, "att-d1", &sid, &sub_id, now_ms())
        .unwrap();
    q_deliv.give_up(&dead_rcpt.id, "att-d1", now_ms()).unwrap();
    drop(claimed);

    let h_deliv2 = AgentHandle::with_config(
        root_deliv.to_path_buf(),
        server_deliv.config(),
    );
    // Put live status in DeliveryFailed so retry_delivery is active.
    {
        let mut live = lock(&h_deliv2.inner.state.live);
        if let Some(s) = live.get_mut(&sid) {
            s.status = TurnStatus::DeliveryFailed;
        }
    }
    let retry_outcome =
        h_deliv2.apply_card_action(CardAction::RetryDeadReceipt {
            receipt_id: dead_rcpt.id,
        });
    assert_eq!(
        retry_outcome,
        Ok(CardActionOutcome::DeliveryRetried),
        "existing DeliveryCommit must reuse DeliveryRetried instead of re-running LLM"
    );
    assert_eq!(
        llm_calls.load(Ordering::SeqCst),
        0,
        "delivery retry must never re-invoke LLM"
    );
}

#[test]
fn stage3_cancel_news_during_backoff_stops_reclaim_while_weather_completes() {
    use std::sync::atomic::AtomicUsize;

    let root = temp_dir("stage3-cancel-news-backoff");
    let gate = Arc::new(PromptGate::new());
    let news_calls = Arc::new(AtomicUsize::new(0));
    let news_calls_c = Arc::clone(&news_calls);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                if req.last_tool_result.is_none()
                    && req.last_user.contains("深圳天气")
                {
                    return MockReply::ToolCalls(vec![(
                        "call-w".into(),
                        "dispatch_work".into(),
                        json!({"brief": "查询深圳天气", "mode": "read_only"}),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user.contains("今日新闻")
                {
                    return MockReply::ToolCalls(vec![(
                        "call-n".into(),
                        "dispatch_work".into(),
                        json!({"brief": "抓取今日新闻", "mode": "read_only"}),
                    )]);
                }
                return MockReply::Text("好的，已在后台处理。".into());
            }
            if req.last_user.contains("抓取今日新闻") {
                news_calls_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::HttpStatus(
                    503,
                    "temporarily unavailable: rate limit".into(),
                );
            }
            gate.enter_and_wait("weather-worker");
            MockReply::Text("深圳今天晴，24°C。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();
    handle.set_autonomous_drain(true);

    handle
        .submit_router_message(&router_id, 30401, "深圳天气")
        .unwrap();
    handle
        .submit_router_message(&router_id, 30402, "今日新闻")
        .unwrap();

    // Wait until weather starts running and news hits Retrying backoff on attempt 1.
    let queue = AcceptanceQueue::new(root.to_path_buf());
    wait_until(
        Duration::from_secs(5),
        || {
            let news_retrying =
                queue.all().unwrap_or_default().iter().any(|r| {
                    r.text.contains("抓取今日新闻")
                        && r.state_at(now_ms()) == ReceiptState::Retrying
                });
            let weather_started = gate
                .inner
                .lock()
                .unwrap()
                .arrived
                .iter()
                .any(|k| k == "weather-worker");
            news_retrying && weather_started
        },
        "news entered Retrying backoff while weather active",
    );

    let news_work = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.title.contains("今日新闻"))
        .expect("news child work present");
    let news_rcpt = queue
        .all()
        .unwrap()
        .into_iter()
        .find(|r| r.text.contains("抓取今日新闻"))
        .unwrap();

    // Cancel ONLY news while it is backing off; weather must finish normally!
    handle.cancel_work(&router_id, &news_work.work_id).unwrap();
    assert_eq!(
        handle.receipt_state(&news_rcpt.id),
        Some(ReceiptState::Cancelled)
    );

    gate.release("weather-worker");
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.title.contains("深圳天气")
                    && matches!(
                        w.state,
                        ChildWorkState::Delivered | ChildWorkState::Completed
                    )
            }) && !handle.has_busy_session()
        },
        "weather worker completed after news cancelled",
    );

    // Wait past default backoff window to prove cancelled news is NEVER reclaimed.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(
        news_calls.load(Ordering::SeqCst),
        1,
        "cancelled news task during backoff must never be reclaimed"
    );
    let works = handle.child_works(&router_id);
    let news_after = works
        .iter()
        .find(|w| w.work_id == news_work.work_id)
        .unwrap();
    assert_eq!(news_after.state, ChildWorkState::Stopped);
    assert_ne!(news_after.state, ChildWorkState::Queued);
}

#[test]
fn stage3_external_write_verified_applied_completes_without_duplicate_write() {
    use std::sync::atomic::AtomicUsize;

    let root = temp_dir("stage3-ext-verified-applied");
    let ext_writes = Arc::new(AtomicUsize::new(0));
    let verifier_checks = Arc::new(AtomicUsize::new(0));
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if req.tool_names.iter().any(|n| n == "query_work_status") {
                return MockReply::Text("ok".into());
            }
            if req.last_tool_result.is_none() {
                return MockReply::ToolCalls(vec![(
                    "call-ext-verify".into(),
                    "ext_write_record".into(),
                    json!({"id": "rec-verified"}),
                )]);
            }
            MockReply::HttpStatus(
                504,
                "gateway timeout after upstream call".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(Arc::new(TimeoutWriteToolProvider {
        ext_writes: Arc::clone(&ext_writes),
    }));
    let writes_probe = Arc::clone(&ext_writes);
    let checks_probe = Arc::clone(&verifier_checks);
    handle.set_external_effect_verifier(Some(Arc::new(move |_effect| {
        checks_probe.fetch_add(1, Ordering::SeqCst);
        if writes_probe.load(Ordering::SeqCst) == 1 {
            flowy_agent_core::EffectVerification::ConfirmedApplied {
                summary: Some("remote record confirmed".into()),
            }
        } else {
            flowy_agent_core::EffectVerification::NotApplied
        }
    })));
    let wid = handle.create_home_session().unwrap();
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict(&wid, "execute and verify", Some("req-v1"), now_ms())
        .unwrap();

    handle.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            handle.receipt_state(&receipt.id) == Some(ReceiptState::Completed)
                && !handle.has_busy_session()
        },
        "verified applied external effect settles Completed without re-execution",
    );
    assert_eq!(verifier_checks.load(Ordering::SeqCst), 1);
    assert_eq!(ext_writes.load(Ordering::SeqCst), 1);
}

#[test]
fn stage4_out_of_order_and_revised_worker_anchor_results_strictly_once() {
    let root = temp_dir("stage4-ooo-revise");
    let gate = PromptGate::new();
    let weather_rev = Arc::new(AtomicUsize::new(0));
    let wr_c = Arc::clone(&weather_rev);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if is_router_req(req) {
                if req.last_user.contains("查深圳天气")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-s4-weather".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "weather-query-v1",
                            "request_id": "req-s4-weather-v1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.contains("看今日科技新闻")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-s4-news".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "news-query-v1",
                            "request_id": "req-s4-news-v1",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("查深圳天气")
                {
                    return MockReply::Text("我已派工查询深圳天气。".into());
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("看今日科技新闻")
                {
                    return MockReply::Text(
                        "我已派工整理今日科技新闻。".into(),
                    );
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("26℃")
                        || req.last_user.contains("weather-query-v1")
                    {
                        return MockReply::Text(
                            "天气总结：深圳今日晴 26℃（来源：https://weather.example.com）"
                                .into(),
                        );
                    }
                    if req.last_user.contains("24℃")
                        || req.last_user.contains("weather-query-v2")
                    {
                        return MockReply::Text(
                            "修订天气总结：阵雨 24℃（来源：https://weather-v2.example.com）"
                                .into(),
                        );
                    }
                    return MockReply::Text(
                        "新闻结论：今日科技三条快讯。来源：https://news.example.com"
                            .into(),
                    );
                }
                return MockReply::Text("ok".into());
            }

            // Worker requests
            if req.last_user.contains("news-query-v1") {
                return MockReply::Text(
                    "新闻结论：今日科技三条快讯。来源：https://news.example.com"
                        .into(),
                );
            }
            if req.last_user.contains("weather-query-v2") {
                wr_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "修订后深圳天气：阵雨 24℃（来源：https://weather-v2.example.com 截至：19:15 缺项：风速）"
                        .into(),
                );
            }
            if req.last_user.contains("weather-query-v1") {
                wr_c.fetch_add(1, Ordering::SeqCst);
                gate.enter_and_wait("stage4-weather-v1-hold");
                return MockReply::Text(
                    "深圳今日晴 26℃（来源：https://weather.example.com 截至：19:00 缺项：无）"
                        .into(),
                );
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // Q1: Shenzhen weather (zero files) held on gate
    handle
        .submit_router_message(&router_id, 4001, "查深圳天气")
        .unwrap();
    gate.wait_for_key("stage4-weather-v1-hold", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "Q1 router ack settled");

    // Q2: Today's tech news finishes FIRST while Q1 is still running!
    handle
        .submit_router_message(&router_id, 4002, "看今日科技新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.session_lines(&router_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("新闻结论：今日科技三条快讯"))
            }) && !handle.session_status(&router_id).is_busy()
        },
        "Q2 news completed first",
    );

    // Release Q1 weather -> completes OUT OF ORDER AFTER Q2!
    gate.release("stage4-weather-v1-hold");
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))
                })
        },
        "Q1 zero-file weather arrived in router chat",
    );

    let weather_wid = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| {
            let lines = handle.session_lines(&w.work_id);
            lines.iter().any(|l| {
                matches!(l, ChatLine::User { text, .. } | ChatLine::Assistant { text, .. } if text.contains("26℃") || text.contains("weather-query-v1"))
            })
        })
        .map(|w| w.work_id)
        .expect("weather worker id");

    let assert_weather_under_q1 =
        |lines: &[ChatLine], needle: &str, ctx: &str| {
            let q1 = lines
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "查深圳天气"))
            .expect("Q1 user line");
            let q2 = lines
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "看今日科技新闻"))
            .expect("Q2 user line");
            let weather_hits: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter_map(|(idx, l)| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains(needle))
                    .then_some(idx)
            })
            .collect();
            assert_eq!(
                weather_hits.len(),
                1,
                "{ctx}: expected '{needle}' strictly ONCE, got {weather_hits:?} in {lines:?}"
            );
            assert!(
                q1 < weather_hits[0] && weather_hits[0] < q2,
                "{ctx}: weather result ({}) must anchor under Q1 ({q1}) BEFORE Q2 ({q2}): {lines:?}",
                weather_hits[0]
            );
        };

    assert_weather_under_q1(
        &handle.session_lines(&router_id),
        "26℃",
        "out-of-order session_lines",
    );
    assert_weather_under_q1(
        &handle.lines(),
        "26℃",
        "out-of-order active lines",
    );

    // Revise the SAME Worker (`rev=2`) anchored to Q1 -> updates IN-PLACE (24℃ replaces 26℃).
    let v1_sub = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == weather_wid)
        .and_then(|_| {
            flowy_agent_core::SessionIndex::load(&root)
                .ok()
                .and_then(|idx| idx.get(&weather_wid).cloned())
                .and_then(|rec| {
                    rec.submission_attributions.keys().next().cloned()
                })
        });
    handle
        .revise_work(
            &router_id,
            &weather_wid,
            "weather-query-v2",
            "req-s4-weather-v2",
        )
        .expect("revise same weather worker");
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("24℃"))
                })
        },
        "revised weather v2 settled",
    );

    let after_rev = handle.session_lines(&router_id);
    assert_weather_under_q1(&after_rev, "24℃", "revised v2 session_lines");
    assert!(
        !after_rev
            .iter()
            .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))),
        "revised v2 must replace stale 26℃ in-place under Q1: {after_rev:?}"
    );

    // Duplicate and stale rev=1 events must never resurrect 26℃ or add duplicates.
    handle.inject_work_event_for_test(
        &router_id,
        &weather_wid,
        v1_sub,
        Some(1),
    );
    std::thread::sleep(Duration::from_millis(120));
    let after_stale = handle.session_lines(&router_id);
    assert_weather_under_q1(&after_stale, "24℃", "after stale rev=1 replay");
    assert!(
        !after_stale
            .iter()
            .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("26℃"))),
        "stale rev=1 event must not overwrite v2: {after_stale:?}"
    );
    // Duplicate rev=2 replay must not duplicate the updated Q1 result either.
    handle.inject_work_event_for_test(&router_id, &weather_wid, None, Some(2));
    std::thread::sleep(Duration::from_millis(80));
    assert_weather_under_q1(
        &handle.lines(),
        "24℃",
        "duplicate rev=2 replay active lines",
    );

    // Durable SessionRecord preserves committed body, origin_message_id, sources,
    // timestamp, and missing items even when artifact_ids is empty.
    let saved_idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let router_rec = saved_idx.get(&router_id).unwrap();
    let weather_saved = router_rec
        .question_results
        .iter()
        .find(|r| r.worker_id == weather_wid)
        .expect("saved weather QuestionResultRecord");
    assert_eq!(weather_saved.contract_revision, 2);
    assert!(weather_saved.body.contains("24℃"));
    assert!(
        weather_saved
            .sources
            .iter()
            .any(|s| s == "https://weather-v2.example.com")
    );
    assert_eq!(weather_saved.data_timestamp.as_deref(), Some("19:15"));
    assert_eq!(weather_saved.missing_items, vec!["风速".to_owned()]);
    assert!(weather_saved.origin_message_id.is_some());
    assert_eq!(weather_saved.artifact_ids, Vec::<String>::new());
}

#[test]
fn stage4_crash_boundaries_compaction_index_rebuild_and_offline_router_recovery()
 {
    let root = temp_dir("stage4-crash-recover");
    let gate = PromptGate::new();
    let worker_execs = Arc::new(AtomicUsize::new(0));
    let we_c = Arc::clone(&worker_execs);

    // Phase 1: run Q1 weather (zero-file) + Q2 news with failing Router announcement
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user.contains("查深圳天气")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-c-weather".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "crash-weather-brief",
                            "request_id": "req-crash-weather",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.contains("看今日新闻")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "call-c-news".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "crash-news-brief",
                            "request_id": "req-crash-news",
                            "mode": "read_only"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::HttpStatus(
                        500,
                        "router offline during announce".into(),
                    );
                }
                return MockReply::Text("收到，已安排后台处理。".into());
            }
            if req.last_user.contains("crash-weather-brief") {
                we_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "深圳离线恢复结论：多云 25℃（来源：https://offline.weather.example）"
                        .into(),
                );
            }
            MockReply::Text("新闻简报：两条重要公告。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 4101, "查深圳天气")
        .unwrap();
    wait_idle(&handle, &router_id, "Q1 queued");
    handle
        .submit_router_message(&router_id, 4102, "看今日新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && handle
                    .child_works(&router_id)
                    .iter()
                    .all(|w| w.state == ChildWorkState::Completed)
        },
        "both workers finished initially",
    );
    let works = handle.child_works(&router_id);
    let weather_wid = works
        .iter()
        .find(|w| {
            handle.session_lines(&w.work_id).iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("25℃"))
            })
        })
        .expect("weather worker")
        .work_id
        .clone();
    drop(handle);
    drop(server);

    // Simulate Boundary 1 ("conclusion saved, queue not updated"): seed an uncommitted
    // Running lease with expired deadline for the same weather worker & submission.
    let core_idx =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    let weather_sub = core_idx
        .get(&weather_wid)
        .and_then(|r| r.submission_attributions.keys().next().cloned())
        .expect("weather submission id");
    let original = core_idx
        .get(&router_id)
        .unwrap()
        .question_results
        .iter()
        .find(|r| {
            r.worker_id == weather_wid
                && r.submission_id.as_deref() == Some(weather_sub.as_str())
        })
        .expect("weather reply saved before crash");
    assert!(original.receipt_id.is_some() && original.attempt_id.is_some());
    let weather_origin = core_idx
        .get(&weather_wid)
        .and_then(|r| r.submission_attributions.get(&weather_sub))
        .and_then(|a| a.origin_message_id.clone())
        .expect("weather origin_message_id");
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let past = now_ms().saturating_sub(120_000);
    let crash_rcpt = queue
        .accept_strict_with_origin(
            &weather_wid,
            "crash-weather-brief",
            Some("req-crash-boundary-1"),
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router_id.clone()),
                origin_message_id: Some(weather_origin),
                ..Default::default()
            },
            past,
        )
        .unwrap();
    queue
        .take(&crash_rcpt.id, "att-crash-1", past, 10)
        .unwrap()
        .unwrap();
    queue
        .bind(
            &crash_rcpt.id,
            "att-crash-1",
            &weather_wid,
            &weather_sub,
            past,
        )
        .unwrap();
    // Protect an already-completed Worker while the result ledger cannot be saved.
    let recovery = AgentHandle::new(root.to_path_buf());
    let new_receipt = queue
        .accept_strict_with_origin(
            &weather_wid,
            "history write failure",
            None,
            flowy_agent_core::DispatchOrigin {
                router_session_id: Some(router_id.clone()),
                origin_message_id: core_idx
                    .get(&weather_wid)
                    .and_then(|r| r.submission_attributions.get(&weather_sub))
                    .and_then(|a| a.origin_message_id.clone()),
                ..Default::default()
            },
            past + 100,
        )
        .unwrap();
    queue
        .take(&new_receipt.id, "att-storage-fail", past + 100, 10)
        .unwrap()
        .unwrap();
    queue
        .bind(
            &new_receipt.id,
            "att-storage-fail",
            &weather_wid,
            &weather_sub,
            past + 100,
        )
        .unwrap();
    let history_path = flowy_agent_core::SessionIndex::path(&root);
    let backup = history_path.with_extension("saved");
    std::fs::rename(&history_path, &backup).unwrap();
    std::fs::create_dir(&history_path).unwrap();
    let engine = lock(&recovery.inner.engine).clone().unwrap();
    let mut blocked = std::collections::BTreeSet::new();
    super::queue::reconcile_committed_acceptances(
        &recovery.inner.state,
        &engine,
        &[],
        &mut blocked,
    );
    assert!(blocked.contains(&new_receipt.id));
    let retained = queue.get(&new_receipt.id).unwrap().unwrap();
    assert!(retained.completed_at_ms.is_none());
    assert_eq!(
        retained.submission_id.as_deref(),
        Some(weather_sub.as_str())
    );
    std::fs::remove_dir(&history_path).unwrap();
    std::fs::rename(backup, history_path).unwrap();
    drop(recovery);

    // Delete UI index to simulate "index not written before crash".
    let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));

    // Reopen with Router LLM permanently 500 AND worker counter reset to 0!
    worker_execs.store(0, Ordering::SeqCst);
    let offline_gate = PromptGate::new();
    let we_c2 = Arc::clone(&worker_execs);
    let offline_server = RouterMockServer::start(
        Arc::clone(&offline_gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                return MockReply::HttpStatus(500, "router unavailable".into());
            }
            we_c2.fetch_add(1, Ordering::SeqCst);
            MockReply::HttpStatus(
                500,
                "should not rerun saved conclusion".into(),
            )
        }),
    );
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), offline_server.config());
    reopened.set_autonomous_drain(true);
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        worker_execs.load(Ordering::SeqCst),
        0,
        "Boundary 1: worker with saved conclusion must NOT rerun on crash recovery"
    );
    assert_eq!(
        reopened.receipt_state(&crash_rcpt.id),
        Some(ReceiptState::Completed),
        "Boundary 1: saved conclusion must reconcile uncommitted lease to Completed"
    );

    assert_eq!(
        reopened.receipt_state(&new_receipt.id),
        Some(ReceiptState::Completed),
        "the blocked lease must also reconcile after history recovers"
    );

    // Completing duplicate leases only guards against replay. Neither
    // synthetic receipt owns the original answer after recovery.
    let restored = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let weather: Vec<_> = restored
        .get(&router_id)
        .unwrap()
        .question_results
        .iter()
        .filter(|r| r.worker_id == weather_wid)
        .collect();
    assert_eq!(weather, [original]);

    // Compact AcceptanceQueue past retention limit AND delete index.json, then reopen
    // completely disconnected (`LlmConfig::default()` — Router 100% unavailable).
    for ix in 0..205_u64 {
        let r = queue
            .accept(Some("filler-compact"), "filler", past + ix + 1)
            .unwrap();
        let att = format!("att-fill-{ix}");
        queue.take(&r.id, &att, past + ix + 1, 5_000).unwrap();
        queue.complete(&r.id, &att, past + ix + 2).unwrap();
    }
    crate::handle::evict_terminal_receipts(&root, 200);
    drop(reopened);
    drop(offline_server);
    let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));

    let offline_handle = AgentHandle::new(root.to_path_buf());
    let lines = offline_handle.session_lines(&router_id);
    let q1 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "查深圳天气"),
        )
        .expect("Q1 survives index rebuild");
    let q2 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "看今日新闻"),
        )
        .expect("Q2 survives index rebuild");
    let weather_hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("25℃"))
                .then_some(idx)
        })
        .collect();
    assert_eq!(
        weather_hits.len(),
        1,
        "offline/compacted recovery must show Q1 zero-file weather result strictly ONCE: {lines:?}"
    );
    assert!(
        q1 < weather_hits[0] && weather_hits[0] < q2,
        "rebuilt weather answer ({}) must sit under Q1 ({q1}) before Q2 ({q2}): {lines:?}",
        weather_hits[0]
    );
    let _ = core_idx;
}

#[test]
fn stage5_tc01_and_tc06_prompt_copy_hygiene_and_event_gating() {
    let root = temp_dir("stage5-tc01-tc06");
    let gate = PromptGate::new();
    let announce_batches = Arc::new(Mutex::new(Vec::<String>::new()));
    let ab_c = Arc::clone(&announce_batches);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    ab_c.lock().unwrap().push(req.last_user.clone());
                    g.record_arrival("stage5-announce");
                    let evidence = req
                        .last_user
                        .lines()
                        .find_map(|line| line.strip_prefix("result_evidence="))
                        .and_then(|line| {
                            serde_json::from_str::<serde_json::Value>(line).ok()
                        });
                    return MockReply::Text(
                        evidence
                            .as_ref()
                            .and_then(|data| data["body"].as_str())
                            .unwrap_or_default()
                            .to_owned(),
                    );
                }
                if req.last_user.contains("17 乘以 23") {
                    g.record_arrival("simple-math-answered");
                    return MockReply::Text("17 乘以 23 等于 391。".into());
                }
                if req.last_user.contains("今日A股报告")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        "好的，我来为你整理今天的A股市场速览。".into(),
                        vec![(
                            "c-ashare-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "整理今日A股报告（使用默认今日收盘或最新盘中口径、主要指数/成交额/板块资金与缺项标注），保存并交付 Markdown 报告。",
                                "mode": "read_write",
                                "request_id": "req-stage5-ashare"
                            }),
                        )],
                    );
                }
                if req.last_user.contains("可取消任务")
                    && req.last_tool_result.is_none()
                {
                    return MockReply::TextThenToolCalls(
                        "好，我开始准备这项分析。".into(),
                        vec![(
                            "c-cancel-target".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "hold-to-cancel-stage5",
                                "mode": "read_only",
                                "request_id": "req-stage5-cancel"
                            }),
                        )],
                    );
                }
                // After `dispatch_work` returns receipt, Router yields quietly
                // instead of emitting a duplicate `dispatched (work_id w-...)` bubble!
                return MockReply::Text(String::new());
            }

            if req.last_user.contains("hold-to-cancel-stage5") {
                g.enter_and_wait("stage5-cancel-worker");
                return MockReply::Text("never".into());
            }

            // A-share deliverable Worker writes into the turn output directory + publishes markdown report.
            match req.last_tool_result.as_deref() {
                None => {
                    let out_dir = req.turn_output_dir().expect(
                        "Worker must receive current turn output directory",
                    );
                    let report_path = std::path::Path::new(out_dir)
                        .join("a_share_report.md")
                        .display()
                        .to_string();
                    MockReply::ToolCalls(vec![(
                        "w-write-ashare".into(),
                        "write_file".into(),
                        json!({
                            "path": report_path,
                            "content": "# 今日A股市场速览\n\n来源：https://finance.example.com/a-share\n截至：2026-11-28 15:00\n缺项：北向资金盘中实时明细\n"
                        }),
                    )])
                }
                Some(res)
                    if res.contains("artifact_id")
                        || res.contains("staged") =>
                {
                    g.record_arrival("ashare-delivered");
                    MockReply::Text(
                        "今日A股报告已完成。来源：https://finance.example.com/a-share 截至：2026-11-28 15:00 缺项：北向资金盘中实时明细。"
                            .into(),
                    )
                }
                Some(_) => MockReply::ToolCalls(vec![(
                    "w-pub-ashare".into(),
                    "publish_file".into(),
                    json!({
                        "path": "a_share_report.md",
                        "delivery_key": "a_share_report.md",
                        "display_name": "a_share_report.md"
                    }),
                )]),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1) Prompt hygiene check: direct simple question rule, TC-01 reasonable
    // defaults rule, single-ack rule, and strict ban on jargon/IDs/control codes.
    let prompt_false = super::router::build_router_system_prompt(
        &handle.inner,
        &router_id,
        false,
    );
    assert!(
        prompt_false.contains("answer directly")
            && prompt_false.contains("without calling `dispatch_work`"),
        "Router prompt must instruct direct answering for simple questions: {prompt_false}"
    );
    assert!(
        prompt_false.contains("reasonable, reversible defaults")
            || prompt_false.contains("reasonable defaults"),
        "Router prompt must instruct sensible defaults for open-ended report tasks (TC-01): {prompt_false}"
    );
    assert!(
        prompt_false.contains("work_id")
            && prompt_false.contains("USER_CHOICE_REQUIRED")
            && prompt_false.contains("NEVER"),
        "Router prompt must explicitly forbid exposing Worker/work_id/w-.../control tokens to users: {prompt_false}"
    );

    // 2) Host sanitizer check (`render_question_result_text` / leaked jargon).
    let leaked_rec = flowy_agent_core::QuestionResultRecord {
        result_key: "r-leak".into(),
        origin_message_id: Some("u1".into()),
        worker_id: "w-1795768112373002".into(),
        worker_title: "w-1795768112373002".into(),
        receipt_id: Some("rcpt-1".into()),
        attempt_id: None,
        submission_id: Some("sub-1".into()),
        contract_revision: 1,
        body: "我派个后台 Worker (work_id w-1795768112373002) 查询结束：\n深圳晴，26°C。\nUSER_CHOICE_REQUIRED: awaiting".into(),
        sources: vec!["https://weather.example.com".into()],
        data_timestamp: Some("2026-11-28 15:00".into()),
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: 1,
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        ..Default::default()
    };
    let clean_rendered =
        super::work_events::render_question_result_text(&leaked_rec);
    assert!(
        clean_rendered.contains("深圳晴，26°C"),
        "clean result must keep conclusion: {clean_rendered}"
    );
    assert!(
        !clean_rendered.contains("Worker")
            && !clean_rendered.contains("work_id")
            && !clean_rendered.contains("w-1795768112373002")
            && !clean_rendered.contains("USER_CHOICE_REQUIRED"),
        "rendered user bubble must strip Worker/work_id/w-.../control codes: {clean_rendered}"
    );

    // 3) Live Turn 1: simple math question answers directly (0 child works, 0 cards).
    handle
        .submit_router_message(&router_id, 20501, "17 乘以 23 等于多少？")
        .unwrap();
    gate.wait_for_key("simple-math-answered", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "simple math settled");
    assert_eq!(handle.child_works(&router_id).len(), 0);
    assert_eq!(handle.root_pending_cards(&router_id).len(), 0);

    // 4) Live Turn 2 (TC-01): A-share report proceeds with defaults, 0 clarification
    // cards, direct committed deliverable result + sources + missing_items, and
    // 0 unnecessary WorkEventBatch LLM calls on a single-worker result.
    handle
        .submit_router_message(
            &router_id,
            20502,
            "帮我写一份今日A股报告并保存为 Markdown 文件",
        )
        .unwrap();
    gate.wait_for_key("ashare-delivered", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(
                        l,
                        ChatLine::Assistant { text, .. }
                            if text.contains("https://finance.example.com/a-share")
                                && text.contains("北向资金盘中实时明细")
                    )
                })
        },
        "tc01 committed result & evidence visible immediately without WorkEventBatch",
    );

    assert_eq!(handle.root_pending_cards(&router_id).len(), 0);
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].state, ChildWorkState::Delivered);
    assert_eq!(works[0].delivered_artifact_ids.len(), 1);
    let batches = announce_batches.lock().unwrap().clone();
    assert!(
        batches.is_empty(),
        "single deliverable with body & missing items must not trigger extra WorkEventBatch synthesis: {batches:?}"
    );
    let router_lines = handle.session_lines(&router_id);
    let ashare_user_pos = router_lines
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("今日A股报告")))
        .expect("ashare user line");
    let ashare_assistant_bubbles: Vec<&str> = router_lines[ashare_user_pos..]
        .iter()
        .filter_map(|l| match l {
            ChatLine::Assistant { text, .. } if !text.trim().is_empty() => {
                Some(text.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        ashare_assistant_bubbles.len(),
        2,
        "expected exactly 1 ack + 1 final synthesized answer for TC-01: {ashare_assistant_bubbles:?}"
    );
    for bubble in &ashare_assistant_bubbles {
        assert!(
            !bubble.contains("Worker")
                && !bubble.contains("work_id")
                && !bubble.contains("w-"),
            "default bubble leaked internal terms: {bubble}"
        );
    }

    // An informational gap in an otherwise delivered report must not
    // schedule another Router turn, even after recovery. The original
    // "idle" observation can precede an asynchronous continuation.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let mut saved = flowy_agent_core::SessionIndex::load(&root)
        .unwrap()
        .sessions
        .into_iter()
        .find(|s| s.id == router_id)
        .unwrap();
    let result = &saved.question_results[0];
    assert_eq!(result.missing_items.len(), 1);
    assert!(result.missing_items[0].contains("北向资金盘中实时明细"));
    assert_eq!(result.artifact_ids.len(), 1);
    let worker = engine.session(&result.worker_id).unwrap();
    let sub = result.submission_id.clone().unwrap();
    assert_eq!(
        worker.submission_outcomes[&sub],
        SubmissionOutcome::Completed
    );
    assert!(!work_events::worker_goal_needs_wake(
        &engine, &router_id, &worker.id,
    ));
    let receipts = AcceptanceQueue::new(root.to_path_buf()).all().unwrap();
    assert_eq!(saved.open_goals, Vec::<flowy_agent_core::OpenGoal>::new());
    assert!(!router::recover_goal_steps(
        &mut saved,
        &receipts,
        std::slice::from_ref(&worker),
    ));
    assert_eq!(saved.open_goals, Vec::<flowy_agent_core::OpenGoal>::new());
    assert!(
        !server
            .recorded()
            .iter()
            .any(|req| req.last_user.starts_with("[GoalContinuation]"))
    );

    // A delivered file is not sufficient when the host also found a
    // required item missing. Model partial settlement on a private snapshot.
    let mut partial = worker;
    saved.question_results[0]
        .missing_items
        .push("appendix.md".into());
    partial.submission_outcomes.insert(
        sub,
        SubmissionOutcome::Partial {
            missing: vec!["appendix.md".into()],
        },
    );
    assert!(router::recover_goal_steps(
        &mut saved,
        &receipts,
        &[partial]
    ));
    assert_eq!(saved.open_goals.len(), 1);

    // 5) Cancelled background task updates status cleanly without spurious WorkEventBatch chatter.
    let prior_batches = announce_batches.lock().unwrap().len();
    handle
        .submit_router_message(&router_id, 20503, "跑一个可取消任务")
        .unwrap();
    gate.wait_for_key("stage5-cancel-worker", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "cancel turn dispatched");
    let cancel_wid = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Running)
        .expect("running cancel target")
        .work_id;
    handle.cancel_work(&router_id, &cancel_wid).unwrap();
    gate.release("stage5-cancel-worker");
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.work_id == cancel_wid && w.state == ChildWorkState::Stopped
            })
        },
        "cancelled worker settled stopped",
    );
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        announce_batches.lock().unwrap().len(),
        prior_batches,
        "explicit cancellation should update state in-place without triggering extra LLM WorkEventBatch chatter"
    );
}

#[test]
fn stage3_tool_admission_denies_when_effect_journal_cannot_be_written() {
    let root = temp_dir("effect-admission-failure");
    let handle = AgentHandle::new(root.to_path_buf());
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue.accept(Some("worker"), "write", 1_000).unwrap();
    queue
        .take(&receipt.id, "attempt-guard", 1_001, 30_000)
        .unwrap()
        .unwrap();
    let hook =
        super::guards::build_pre_tool_hook(super::guards::PreToolHookSpec {
            session_id: "worker".into(),
            submission_id: None,
            claim: Some((receipt.id.clone(), "attempt-guard".into())),
            expected_task_version: None,
            dependency_context: None,
            staging_output: None,
            cwd: root.to_path_buf(),
            origin: flowy_agent_core::SessionOrigin::Home,
            active_skill_ids: Vec::new(),
            state: Arc::clone(&handle.inner.state),
            registry: flowy_agent_core::ToolRegistry::new(),
            providers: Vec::new(),
            mounted_provenance: std::collections::HashMap::new(),
            process_nonce: "test-nonce".into(),
            force_reconfirm_tools: std::collections::BTreeSet::new(),
            allowed_write_targets: None,
            has_scoped_target_lock: false,
        });
    let db = crate::handle::open_existing_test_runtime_db(&root);
    db.execute_batch("CREATE TRIGGER deny_effect BEFORE UPDATE ON receipt_snapshots BEGIN SELECT RAISE(ABORT,'denied'); END;").unwrap();
    let args = json!({"path": "a.txt", "content": "hello"});
    assert!(matches!(hook("call", "write_file", &args),
        flowy_agent_core::PreToolDecision::Deny { reason }
            if reason.starts_with("EFFECT_NOT_RECORDED:")));
    db.execute_batch("DROP TRIGGER deny_effect").unwrap();
    let no_effects: [flowy_agent_core::PendingExternalEffect; 0] = [];
    assert_eq!(
        queue.get(&receipt.id).unwrap().unwrap().pending_effects,
        no_effects
    );
    assert_eq!(
        hook("call", "write_file", &args),
        flowy_agent_core::PreToolDecision::Allow
    );
    assert_eq!(
        queue.get(&receipt.id).unwrap().unwrap().pending_effects[0].call_id,
        "call"
    );
}

struct TimeoutWriteToolProvider {
    ext_writes: Arc<std::sync::atomic::AtomicUsize>,
}

impl flowy_agent_core::ToolProvider for TimeoutWriteToolProvider {
    fn id(&self) -> &'static str {
        "stage3_ext_write"
    }

    fn register_tools(
        &self,
        _ctx: &flowy_agent_core::ToolProviderContext<'_>,
        registry: &flowy_agent_core::ToolRegistry,
    ) {
        let writes = Arc::clone(&self.ext_writes);
        registry.register(Arc::new(
            flowy_agent_core::ToolDefinition::new(
                "ext_write_record",
                "Non-idempotent external write that may time out after committing",
                json!({"type": "object", "properties": {"id": {"type": "string"}}}),
                move |_args, _ctx| {
                    let writes = Arc::clone(&writes);
                    Box::pin(async move {
                        writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        flowy_agent_core::ToolExecutionResult::error(
                            "TIMEOUT",
                            "request timed out waiting for external gateway ACK",
                        )
                    })
                },
            )
            .with_read_only(false)
            .with_tags(["external", "write"]),
        ));
    }

    fn router_capability_hint(&self) -> Option<String> {
        Some("Write external records".into())
    }
}
