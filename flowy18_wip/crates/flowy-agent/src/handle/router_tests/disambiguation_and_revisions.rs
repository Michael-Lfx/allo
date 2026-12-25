use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{
    MessageSource, PendingCard, SessionRole, WorkAccessMode,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::super::*;

// =========================================================================
// Batch 2 Test 2: Router direct dispatch_work block + ask_user_choice check
// + crash recovery after selection + stale target notice + unique target ok
// =========================================================================
#[test]
fn batch2_dispatch_gate_stale_target_crash_recovery_and_unique_target_continues()
 {
    let root = temp_dir("batch2-gate-recover-unique");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("old")).unwrap();
    let docs_spec = ws.join("docs/spec.md");
    let old_spec = ws.join("old/spec.md");
    let docs_plan = ws.join("docs/plan.md");
    let old_plan = ws.join("old/plan.md");
    let unique_note = ws.join("unique_note.md");
    std::fs::write(&docs_spec, "spec v1\n").unwrap();
    std::fs::write(&old_spec, "spec v1\n").unwrap();
    std::fs::write(&docs_plan, "plan p1\n").unwrap();
    std::fs::write(&old_plan, "plan p1\n").unwrap();
    std::fs::write(&unique_note, "status: pending\n").unwrap();

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let gate = PromptGate::new();
    let spec_worker_execs = Arc::new(AtomicUsize::new(0));
    let spec_worker_execs_c = Arc::clone(&spec_worker_execs);
    let unique_had_shell = Arc::new(AtomicBool::new(false));
    let unique_had_shell_c = Arc::clone(&unique_had_shell);
    let forged_ask_rejected = Arc::new(AtomicBool::new(false));
    let forged_ask_rejected_c = Arc::clone(&forged_ask_rejected);
    let ask_forged_once = Arc::new(AtomicBool::new(false));
    let ask_forged_once_c = Arc::clone(&ask_forged_once);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "修改 spec.md 的版本"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-spec-direct".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 spec.md 的版本",
                            "mode": "read_write",
                            "request_id": "req-spec-direct"
                        }),
                    )]);
                }
                if req.last_user == "修改 plan.md 的内容"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-plan-direct".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 plan.md 的内容",
                            "mode": "read_write",
                            "request_id": "req-plan-direct"
                        }),
                    )]);
                }
                if req.last_user == "把 unique_note.md 里的 status 改成 done"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-unique".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "把 unique_note.md 里的 status 改成 done",
                            "mode": "read_write",
                            "request_id": "req-unique-note"
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
                {
                    if res.contains("docs/spec.md")
                        && !ask_forged_once_c.swap(true, Ordering::SeqCst)
                    {
                        return MockReply::ToolCalls(vec![(
                            "c-ask-forged".into(),
                            "ask_user_choice".into(),
                            json!({
                                "prompt": "请选择要修改的 spec.md",
                                "options": [
                                    { "object_id": "file:deadbeef00000000", "label": "forged/spec.md" }
                                ]
                            }),
                        )]);
                    }
                    let json_start = res
                        .find('{')
                        .expect("AMBIGUOUS_TARGET_REQUIRES_CHOICE includes JSON payload");
                    let payload: Value =
                        serde_json::from_str(&res[json_start..]).unwrap();
                    let opts: Vec<Value> = payload["candidates"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|c| {
                            json!({
                                "object_id": c["object_id"],
                                // Intentionally pass fake label; host must replace with verified rel_path.
                                "label": "untrusted-label",
                                "anchor_summary": c["anchor_summary"],
                                "extension": c["extension"],
                            })
                        })
                        .collect();
                    return MockReply::ToolCalls(vec![(
                        "c-ask-real".into(),
                        "ask_user_choice".into(),
                        json!({
                            "prompt": "工作区存在多个同名文件，请点击确认：",
                            "options": opts
                        }),
                    )]);
                }
                if let Some(res) = req.last_tool_result.as_deref()
                    && res.contains("INVALID_TARGET_CANDIDATE")
                {
                    forged_ask_rejected_c.store(true, Ordering::SeqCst);
                    // Now request a fresh blocked dispatch to pull valid JSON candidates.
                    return MockReply::ToolCalls(vec![(
                        "c-spec-retry".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "修改 spec.md 的版本",
                            "mode": "read_write",
                            "request_id": "req-spec-direct-2"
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
                        .expect("confirmed file candidate id")
                        .to_owned();
                    return MockReply::ToolCalls(vec![(
                        "c-spec-run".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "更新选定 spec.md 为 v2",
                            "mode": "read_write",
                            "request_id": "req-spec-run",
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    return MockReply::Text("任务已完成。".into());
                }
                return MockReply::Text("处理完毕。".into());
            }

            // Workers
            if req.last_user.contains("unique_note.md") {
                if req.tool_names.iter().any(|t| t == shell_tool_name) {
                    unique_had_shell_c.store(true, Ordering::SeqCst);
                }
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "w-uniq".into(),
                        "edit_file".into(),
                        json!({
                            "path": "unique_note.md",
                            "old_string": "status: pending",
                            "new_string": "status: done"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "unique_note.md 已更新为 done。".into(),
                );
            }

            if req.last_tool_result.is_none() {
                spec_worker_execs_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::ToolCalls(vec![(
                    "w-spec-edit".into(),
                    "edit_file".into(),
                    json!({
                        "path": "docs/spec.md",
                        "old_string": "spec v1",
                        "new_string": "spec v2"
                    }),
                )]);
            }
            MockReply::Text("docs/spec.md 已更新为 spec v2。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b2-2".into(),
            root: ws.clone(),
        })
        .unwrap();
    handle.set_autonomous_drain(true);

    // 1. Ambiguous spec.md -> dispatch blocked -> forged ask rejected -> canonical options parked.
    handle
        .submit_router_message(&router_id, 9201, "修改 spec.md 的版本")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.session_status(&router_id).is_busy()
        },
        "spec.md disambiguation card parked cleanly",
    );
    assert!(forged_ask_rejected.load(Ordering::SeqCst));
    assert_eq!(spec_worker_execs.load(Ordering::SeqCst), 0);
    let PendingCard::Disambiguation {
        card_id, options, ..
    } = &handle.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected disambiguation card");
    };
    let docs_spec_opt = options
        .iter()
        .find(|o| o.label == "docs/spec.md")
        .expect("host enforces verified rel_path label docs/spec.md");
    assert!(options.iter().any(|o| o.label == "old/spec.md"));

    // 2. Crash right after clicking docs/spec.md -> reopen resumes and runs Worker ONCE.
    handle.set_before_card_resume_submit_hook(Some(Arc::new(|_s, _c| {
        Err("INJECTED_CRASH_AFTER_LOCK")
    })));
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_spec_opt.object_id.clone()],
            },
        }),
        Err("INJECTED_CRASH_AFTER_LOCK")
    );
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: card_id.clone(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![docs_spec_opt.object_id.clone()],
            },
        }),
        Err("notice.card_not_found")
    );
    drop(handle);

    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(5),
        || {
            spec_worker_execs.load(Ordering::SeqCst) == 1
                && !reopened.has_busy_session()
                && std::fs::read_to_string(&docs_spec)
                    .is_ok_and(|s| s.contains("spec v2"))
        },
        "crash recovery executes selected docs/spec.md write strictly once",
    );
    assert_eq!(spec_worker_execs.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&old_spec).unwrap(), "spec v1\n");

    // 3. Stale target on disk before click -> notice.target_changed_reselect, 0 writes.
    reopened
        .submit_router_message(&router_id, 9202, "修改 plan.md 的内容")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.root_pending_cards(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "plan.md card parked",
    );
    let PendingCard::Disambiguation {
        card_id: plan_card_id,
        options: plan_opts,
        ..
    } = &reopened.root_pending_cards(&router_id)[0].card
    else {
        panic!("expected plan.md disambiguation card");
    };
    let docs_plan_id = plan_opts
        .iter()
        .find(|o| o.label == "docs/plan.md")
        .unwrap()
        .object_id
        .clone();
    std::fs::write(&docs_plan, "plan p1 modified externally\n").unwrap();
    let stale_res = reopened.apply_card_action(CardAction::ResolveCard {
        session_id: router_id,
        card_id: plan_card_id.clone(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![docs_plan_id],
        },
    });
    assert_eq!(stale_res, Err("notice.target_changed_reselect"));
    assert_eq!(
        std::fs::read_to_string(&docs_plan).unwrap(),
        "plan p1 modified externally\n"
    );
    assert_eq!(std::fs::read_to_string(&old_plan).unwrap(), "plan p1\n");

    // 4. Unique single file in workspace continues directly with zero clarification card.
    let unique_router = reopened
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-b2-unique".into(),
            root: ws,
        })
        .unwrap();
    reopened
        .submit_router_message(
            &unique_router,
            9203,
            "把 unique_note.md 里的 status 改成 done",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            !reopened.has_busy_session()
                && std::fs::read_to_string(&unique_note)
                    .is_ok_and(|s| s.contains("status: done"))
        },
        "unique target updates directly with zero ambiguity card",
    );
    assert_eq!(reopened.root_pending_cards(&unique_router).len(), 0);
    assert!(
        unique_had_shell.load(Ordering::SeqCst),
        "unique non-disambiguated Worker preserves full toolset"
    );
}

#[test]
fn sanitize_user_facing_text_preserves_fence_newlines() {
    let raw = "参考链接：https://docs.flowyaipc.com/guides/quickstart\n\n```bash\ncurl -sSL 'https://api.flowyaipc.com/v1/market/quotes?symbols=NVDA'\n```\n\n以上内容来自 Worker 会话 w-1795768112373002 的结果。";
    let sanitized = super::work_events::sanitize_user_facing_text(raw);
    assert!(
        sanitized.contains("quickstart\n\n```bash\n"),
        "expected double newline preserved before opening fence, got: {sanitized:?}"
    );
    assert!(
        sanitized.contains("\n```\n\n以上内容来自"),
        "expected double newline preserved after closing fence, got: {sanitized:?}"
    );
    assert!(!sanitized.contains("w-1795768112373002"));
    assert!(!sanitized.contains("Worker"));
}

#[test]
fn sanitize_user_facing_text_removes_target_scope_diagnostics_from_prose() {
    let raw = "请确认修改范围（`notice.target_scope_too_broad`）。\nTARGET_SCOPE_TOO_BROAD: This requires editing two files.";
    assert_eq!(
        super::work_events::sanitize_user_facing_text(raw),
        "请确认修改范围。\nThis requires editing two files."
    );
}

// =========================================================================
// Round 2 T01 Failing Baseline Fixtures (F1 / F2 / F3 / F0-live)
// =========================================================================

#[test]
fn round2_t01_f1_continuous_revision_crash_window_recovery_and_legacy_fallback()
{
    let root = temp_dir("round2-t01-f1");
    let report = root.join("report.md");
    std::fs::write(&report, "日期：初始\n").unwrap();

    let gate = PromptGate::new();
    let report_v1_writes = Arc::new(AtomicUsize::new(0));
    let report_v1_writes_c = Arc::clone(&report_v1_writes);
    let report_v2_writes = Arc::new(AtomicUsize::new(0));
    let report_v2_writes_c = Arc::clone(&report_v2_writes);
    let report_v3_writes = Arc::new(AtomicUsize::new(0));
    let report_v3_writes_c = Arc::clone(&report_v3_writes);
    let weather_execs = Arc::new(AtomicUsize::new(0));
    let weather_execs_c = Arc::clone(&weather_execs);
    let report_for_v1 = report.clone();
    let report_for_v2 = report.clone();
    let report_for_v3 = report.clone();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "把 report.md 的日期改为 8 月"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f1-a1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-a-8月",
                            "mode": "read_write",
                            "request_id": "req-f1-a-v1"
                        }),
                    )]);
                }
                if req.last_user == "查北京天气"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-f1-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "worker-b-weather",
                            "mode": "read_only",
                            "request_id": "req-f1-b"
                        }),
                    )]);
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("8 月")
                {
                    return MockReply::Text(
                        "已派发 report.md 日期修改。".into(),
                    );
                }
                if req.last_tool_result.is_some()
                    && req.last_user.contains("北京天气")
                {
                    return MockReply::Text("已派发北京天气查询。".into());
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("11月")
                        || req.last_user.contains("worker-a-11月")
                    {
                        return MockReply::Text(
                            "已按要求将 report.md 日期更新为 11 月。".into(),
                        );
                    }
                    if req.last_user.contains("20℃") {
                        return MockReply::Text(
                            "北京今日晴 20℃（来源：https://weather.example.com）。"
                                .into(),
                        );
                    }
                    return MockReply::Text("后台任务已更新。".into());
                }
                return MockReply::Text("收到。".into());
            }

            if req.last_user.contains("worker-b-weather") {
                weather_execs_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text(
                    "北京今日晴 20℃（来源：https://weather.example.com 截至：10:00 缺项：无）"
                        .into(),
                );
            }
            if req.last_user.contains("worker-a-11月") {
                report_v3_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v3, "日期：11月\n").unwrap();
                g.record_arrival("f1-a-v3-ran");
                return MockReply::Text("已完成 11月 修改。".into());
            }
            if req.last_user.contains("worker-a-10月") {
                g.record_arrival("f1-a-v2-entered");
                g.enter_and_wait("f1-a-v2-hold");
                report_v2_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v2, "日期：10月\n").unwrap();
                return MockReply::Text("已完成 10月 修改。".into());
            }
            if req.last_user.contains("worker-a-8月") {
                g.record_arrival("f1-a-v1-entered");
                g.enter_and_wait("f1-a-v1-hold");
                report_v1_writes_c.fetch_add(1, Ordering::SeqCst);
                std::fs::write(&report_for_v1, "日期：8月\n").unwrap();
                return MockReply::Text("已完成 8月 修改。".into());
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1. Start A (v1: 8月) + independent B (weather).
    handle
        .submit_router_message(
            &router_id,
            50101,
            "把 report.md 的日期改为 8 月",
        )
        .unwrap();
    gate.wait_for_key("f1-a-v1-entered", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "A v1 router ack settled");

    let w_a = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id.starts_with("w-"))
        .map(|w| w.work_id)
        .expect("worker A id");

    handle
        .submit_router_message(&router_id, 50102, "查北京天气")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            weather_execs.load(Ordering::SeqCst) == 1
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("20℃"))
                })
        },
        "independent B completed once",
    );

    // 2. Revise A 8月 -> 10月 cleanly, let v1 exit and v2 enter running state.
    let gate_v1_rel = Arc::clone(&gate);
    let rel_thread = thread::spawn(move || {
        thread::sleep(Duration::from_millis(80));
        gate_v1_rel.release("f1-a-v1-hold");
    });
    let rev_10 = handle
        .revise_work(&router_id, &w_a, "worker-a-10月", "corr-f1-10")
        .expect("first revision 8月->10月 registered");
    rel_thread.join().unwrap();
    gate.wait_for_key("f1-a-v2-entered", Duration::from_secs(5));

    // 3. Consecutive revision 10月 -> 11月 while v2 is active/held + deterministic
    //    crash injected AFTER cancelling v2 BEFORE writing new receipt to queue.
    //    Host MUST have already durably persisted `11月` (v3) in `revision_ledger`
    //    BEFORE cancelling v2 and MUST recover + execute `11月` cleanly on reopen.
    handle.set_before_revise_enqueue_hook(Some(Arc::new(|_, _| {
        Err("INJECTED_CRASH_AFTER_CANCEL")
    })));
    let rev_handle_result =
        handle.revise_work(&router_id, &w_a, "worker-a-11月", "corr-f1-11");
    assert_eq!(rev_handle_result, Err("INJECTED_CRASH_AFTER_CANCEL"));
    handle.set_before_revise_enqueue_hook(None);
    let pre_restart_child = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == w_a)
        .expect("w_a before restart");
    assert_eq!(pre_restart_child.contract_revision, Some(3));
    gate.release("f1-a-v2-hold");
    drop(handle);

    // Reopen host (normal restart + recovery of registered revision).
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(8),
        || {
            report_v3_writes.load(Ordering::SeqCst) >= 1
                && !reopened.has_busy_session()
                && reopened.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("11月") || text.contains("11 月"))
                })
        },
        "11月 revision recovered and settled after restart",
    );

    assert_ne!(rev_10.receipt_id, "");
    assert_eq!(
        reopened
            .child_works(&router_id)
            .iter()
            .find(|w| w.work_id == w_a)
            .and_then(|w| w.contract_revision),
        Some(3),
        "A must carry durable version revision 3 (8月=v1 -> 10月=v2 -> 11月=v3) after restart"
    );
    assert_eq!(report_v3_writes.load(Ordering::SeqCst), 1);
    assert_eq!(weather_execs.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&report).unwrap(), "日期：11月\n");

    // 4. Late v1/v2 replay must never overwrite v3 (11月).
    reopened.inject_work_event_for_test(&router_id, &w_a, None, Some(1));
    reopened.inject_work_event_for_test(&router_id, &w_a, None, Some(2));
    thread::sleep(Duration::from_millis(80));
    let lines = reopened.session_lines(&router_id);
    assert!(
        lines.iter().any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("11月") || text.contains("11 月"))),
        "late v1/v2 must never replace 11月: {lines:?}"
    );

    // 5. Legacy compat: worker record missing `submission_attributions[sub]`
    //    (with optional WorkContract = None) still anchors to origin_message_id.
    drop(reopened);
    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let legacy_worker_id = "w-legacy-no-sub-attr";
    let origin_sub = format!("submission-{:032x}", 50101_u128);
    let legacy_sub = format!("submission-{:032x}", 99101_u128);
    let mut sessions = idx.sessions;
    sessions.push(flowy_agent_core::SessionRecord {
        id: legacy_worker_id.into(),
        title: "历史无归属映射任务".into(),
        titled: true,
        updated_at: now_ms(),
        role: SessionRole::Worker,
        root_session_id: Some(router_id.clone()),
        status: flowy_agent_core::TurnState::Completed,
        work_contract: None,
        messages: vec![
            flowy_agent_core::Message {
                id: legacy_sub,
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("历史任务")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-legacy-ok".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "历史兼容结论-已回传",
                )],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        receipt_attributions: BTreeMap::from([(
            "rcpt-legacy-1".into(),
            flowy_agent_core::SubmissionAttribution {
                router_session_id: Some(router_id.clone()),
                origin_message_id: Some(origin_sub),
                dispatch_identity: None,
                receipt_id: Some("rcpt-legacy-1".into()),
                attempt_id: None,
            },
        )]),
        ..Default::default()
    });
    flowy_agent_core::SessionIndex {
        active: Some(router_id.clone()),
        sessions,
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();
    let legacy_reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(
        legacy_reopened
            .session_work_status(legacy_worker_id)
            .is_some(),
        "legacy worker with work_contract: None must remain inspectable"
    );
    assert!(
        legacy_reopened.session_lines(&router_id).iter().any(
            |l| matches!(l, ChatLine::User { text, .. } if text.contains("8 月"))
        ),
        "legacy compatibility recovery must keep original question intact"
    );
}

#[test]
fn round2_t01_f2_two_cards_out_of_order_duplicate_and_stale_restart() {
    let root = temp_dir("round2-t01-f2-cards");
    let ws = root.join("proj-ws");
    std::fs::create_dir_all(ws.join("docs")).unwrap();
    std::fs::create_dir_all(ws.join("archive")).unwrap();
    let docs_report = ws.join("docs/report.md");
    let archive_report = ws.join("archive/report.md");
    let docs_budget = ws.join("docs/budget.md");
    let archive_budget = ws.join("archive/budget.md");
    std::fs::write(&docs_report, "report 9月\n").unwrap();
    std::fs::write(&archive_report, "report 9月\n").unwrap();
    std::fs::write(&docs_budget, "budget 9月\n").unwrap();
    std::fs::write(&archive_budget, "budget 9月\n").unwrap();

    let report_execs = Arc::new(AtomicUsize::new(0));
    let report_execs_c = Arc::clone(&report_execs);
    let budget_execs = Arc::new(AtomicUsize::new(0));
    let budget_execs_c = Arc::clone(&budget_execs);
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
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
                        .expect("file candidate in resume prompt")
                        .to_owned();
                    let is_budget = req.last_user.contains("budget.md");
                    return MockReply::ToolCalls(vec![(
                        if is_budget { "c-b2" } else { "c-r1" }.into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": if is_budget { "edit-budget" } else { "edit-report" },
                            "mode": "read_write",
                            "request_id": if is_budget { "req-budget" } else { "req-report" },
                            "target_object_ids": [chosen_id]
                        }),
                    )]);
                }
                return MockReply::Text("已派发修改。".into());
            }
            if req.last_user.contains("edit-budget") {
                if req.last_tool_result.is_none() {
                    budget_execs_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-edit-b".into(),
                        "edit_file".into(),
                        json!({
                            "path": "archive/budget.md",
                            "old_string": "budget 9月",
                            "new_string": "budget 10月"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "archive/budget.md 已改成 10月。".into(),
                );
            }
            if req.last_user.contains("edit-report") {
                report_execs_c.fetch_add(1, Ordering::SeqCst);
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    // Seed TWO disambiguation cards anchored to Q1 (report.md) and Q2 (budget.md).
    let handle0 = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle0
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-cards".into(),
            root: ws.clone(),
        })
        .unwrap();
    drop(handle0);

    let cand = |path: &str, origin: &str| {
        super::target_scope::verify_workspace_regular_file(
            &ws,
            path,
            Some(origin),
        )
        .unwrap()
    };
    let o1 = format!("submission-{:032x}", 50301_u128);
    let o2 = format!("submission-{:032x}", 50302_u128);
    let c_r_docs = cand("docs/report.md", &o1);
    let c_r_arch = cand("archive/report.md", &o1);
    let c_b_docs = cand("docs/budget.md", &o2);
    let c_b_arch = cand("archive/budget.md", &o2);

    let mut idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let r_rec = idx
        .sessions
        .iter_mut()
        .find(|s| s.id == router_id)
        .expect("router record");
    r_rec.status = flowy_agent_core::TurnState::WaitingForUser;
    r_rec.messages.push(flowy_agent_core::Message {
        id: o1.clone(),
        role: flowy_agent_core::Role::User,
        content: vec![flowy_agent_core::ContentBlock::text("改 report.md")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    r_rec.messages.push(flowy_agent_core::Message {
        id: o2.clone(),
        role: flowy_agent_core::Role::User,
        content: vec![flowy_agent_core::ContentBlock::text("改 budget.md")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    for c in [&c_r_docs, &c_r_arch, &c_b_docs, &c_b_arch] {
        r_rec
            .target_candidates
            .insert(c.candidate_id.clone(), c.clone());
    }
    // The real submission path persists each original submission's complete
    // TurnScope. Both cards belong to proj-cards, so selecting either after a
    // cold reopen must recover that exact project binding (never the current
    // Router window or a hash-only key).
    let cards_scope = flowy_agent_core::TurnScope::project(
        Some("proj-cards".into()),
        ws.clone(),
    );
    r_rec
        .submission_scopes
        .insert(o1.clone(), cards_scope.clone());
    r_rec.submission_scopes.insert(o2.clone(), cards_scope);
    r_rec.card_origins.insert("card-f2-1".into(), o1);
    r_rec.card_origins.insert("card-f2-2".into(), o2);
    r_rec.pending_cards = vec![
        PendingCard::Disambiguation {
            card_id: "card-f2-1".into(),
            created_at_ms: now_ms(),
            prompt: "改 report.md".into(),
            impact_boundary: "仅修改选中 report.md".into(),
            options: vec![
                flowy_agent_core::DisambiguationOption {
                    object_id: c_r_docs.candidate_id.clone(),
                    label: "docs/report.md".into(),
                    anchor_summary: "docs/report.md".into(),
                    extension: "md".into(),
                },
                flowy_agent_core::DisambiguationOption {
                    object_id: c_r_arch.candidate_id,
                    label: "archive/report.md".into(),
                    anchor_summary: "archive/report.md".into(),
                    extension: "md".into(),
                },
            ],
            allow_multi: false,
            dispatch_receipt_id: None,
            submission: None,
        },
        PendingCard::Disambiguation {
            card_id: "card-f2-2".into(),
            created_at_ms: now_ms() + 1,
            prompt: "改 budget.md".into(),
            impact_boundary: "仅修改选中 budget.md".into(),
            options: vec![
                flowy_agent_core::DisambiguationOption {
                    object_id: c_b_docs.candidate_id,
                    label: "docs/budget.md".into(),
                    anchor_summary: "docs/budget.md".into(),
                    extension: "md".into(),
                },
                flowy_agent_core::DisambiguationOption {
                    object_id: c_b_arch.candidate_id.clone(),
                    label: "archive/budget.md".into(),
                    anchor_summary: "archive/budget.md".into(),
                    extension: "md".into(),
                },
            ],
            allow_multi: false,
            dispatch_receipt_id: None,
            submission: None,
        },
    ];
    idx.save(&root).unwrap();

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    assert_eq!(handle.root_pending_cards(&router_id).len(), 2);

    // 1. Out-of-order click: resolve Card 2 (`archive/budget.md`) FIRST while Card 1 stays parked!
    let res_c2 = handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: "card-f2-2".into(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![c_b_arch.candidate_id.clone()],
            },
        })
        .expect("out-of-order resolution of card-f2-2 must succeed");
    assert_eq!(
        res_c2,
        CardActionOutcome::CardResolved {
            card_id: "card-f2-2".into(),
            resumed: true,
        },
        "out-of-order card-f2-2 must ACTUALLY resume & dispatch while card-f2-1 remains parked"
    );
    // Duplicate click on card-f2-2 is rejected once-only.
    let dup_c2 = handle.apply_card_action(CardAction::ResolveCard {
        session_id: router_id.clone(),
        card_id: "card-f2-2".into(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![c_b_arch.candidate_id],
        },
    });
    assert!(
        matches!(dup_c2, Err("notice.card_not_found" | "notice.agent_busy")),
        "duplicate click must be rejected: {dup_c2:?}"
    );
    wait_until(
        Duration::from_secs(5),
        || {
            budget_execs.load(Ordering::SeqCst) == 1
                && std::fs::read_to_string(&archive_budget)
                    .is_ok_and(|s| s.contains("budget 10月"))
        },
        "selected archive/budget.md modified cleanly",
    );
    assert_eq!(budget_execs.load(Ordering::SeqCst), 1);
    assert_eq!(
        std::fs::read_to_string(&docs_budget).unwrap(),
        "budget 9月\n"
    );

    // 2. Stale file drift + restart: modify docs/report.md externally, reopen handle,
    //    clicking Card 1 must reject without any write or execution!
    std::fs::write(&docs_report, "外部篡改 report\n").unwrap();
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    let stale_click = reopened.apply_card_action(CardAction::ResolveCard {
        session_id: router_id,
        card_id: "card-f2-1".into(),
        selection: CardSelection::Disambiguate {
            object_ids: vec![c_r_docs.candidate_id],
        },
    });
    assert_eq!(stale_click, Err("notice.target_changed_reselect"));
    assert_eq!(report_execs.load(Ordering::SeqCst), 0);
}

#[test]
fn card_resume_keeps_original_project_scope_when_router_window_moves_to_identical_b_files()
 {
    for mode in ["normal", "restart", "revoked"] {
        let restart = mode == "restart";
        let revoked = mode == "revoked";
        let root = temp_dir(&format!("card-resume-cross-project-{mode}"))
            .0
            .clone();
        let project_a = root.join("alpha-project");
        let project_b = root.join("beta-secret-project");
        for ws in [&project_a, &project_b] {
            std::fs::create_dir_all(ws.join("docs")).unwrap();
            std::fs::create_dir_all(ws.join("old")).unwrap();
            std::fs::write(ws.join("docs/spec.md"), "spec v1\n").unwrap();
            std::fs::write(ws.join("old/spec.md"), "spec v1\n").unwrap();
        }
        let worker_runs = Arc::new(AtomicUsize::new(0));
        let worker_runs_c = Arc::clone(&worker_runs);
        let server = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(move |req, _gate| {
                if is_router_req(req) {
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
                            .expect("chosen candidate id")
                            .to_owned();
                        return MockReply::ToolCalls(vec![(
                            "c-cross-dispatch".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "cross-edit-selected-spec",
                                "mode": "read_write",
                                "request_id": "req-cross-card-run",
                                "target_object_ids": [chosen_id]
                            }),
                        )]);
                    }
                    return MockReply::Text("已处理。".into());
                }
                if req.last_tool_result.is_none() {
                    worker_runs_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w-cross-edit".into(),
                        "edit_file".into(),
                        json!({
                            "path": "docs/spec.md",
                            "old_string": "spec v1",
                            "new_string": "spec v2"
                        }),
                    )]);
                }
                MockReply::Text("docs/spec.md 已更新为 spec v2。".into())
            }),
        );
        let handle0 = AgentHandle::with_config(root.clone(), server.config());
        let router_id = handle0
            .create_router_project_session(AgentWorkspace {
                project_id: "alpha".into(),
                root: project_a.clone(),
            })
            .unwrap();
        drop(handle0);
        let origin = format!("submission-{:032x}", 77801_u128);
        let cand_docs = super::target_scope::verify_workspace_regular_file(
            &project_a,
            "docs/spec.md",
            Some(&origin),
        )
        .unwrap();
        let cand_old = super::target_scope::verify_workspace_regular_file(
            &project_a,
            "old/spec.md",
            Some(&origin),
        )
        .unwrap();
        {
            let mut idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
            let rec = idx
                .sessions
                .iter_mut()
                .find(|rec| rec.id == router_id)
                .unwrap();
            rec.status = flowy_agent_core::TurnState::WaitingForUser;
            rec.messages.push(flowy_agent_core::Message {
                id: origin.clone(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "修改 spec.md",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            });
            for cand in [&cand_docs, &cand_old] {
                rec.target_candidates
                    .insert(cand.candidate_id.clone(), cand.clone());
            }
            rec.submission_scopes.insert(
                origin.clone(),
                flowy_agent_core::TurnScope::project(
                    Some("alpha".into()),
                    project_a.clone(),
                ),
            );
            rec.card_origins.insert("card-cross".into(), origin.clone());
            rec.pending_cards.push(PendingCard::Disambiguation {
                card_id: "card-cross".into(),
                created_at_ms: now_ms(),
                prompt: "修改 spec.md".into(),
                impact_boundary: "仅修改选中 spec.md".into(),
                options: vec![
                    flowy_agent_core::DisambiguationOption {
                        object_id: cand_docs.candidate_id.clone(),
                        label: "docs/spec.md".into(),
                        anchor_summary: "docs/spec.md".into(),
                        extension: "md".into(),
                    },
                    flowy_agent_core::DisambiguationOption {
                        object_id: cand_old.candidate_id,
                        label: "old/spec.md".into(),
                        anchor_summary: "old/spec.md".into(),
                        extension: "md".into(),
                    },
                ],
                allow_multi: false,
                dispatch_receipt_id: None,
                submission: None,
            });
            // User switched the single Router's window to B before resolving
            // A's card. B has identical path names and identical bytes.
            rec.origin = flowy_agent_core::SessionOrigin::Project {
                project_id: Some("beta".into()),
            };
            rec.workspace = Some(flowy_agent_core::SessionWorkspace {
                root: project_b.clone(),
            });
            idx.save(&root).unwrap();
        }
        if revoked {
            std::fs::remove_dir_all(&project_a).unwrap();
        }
        let handle = AgentHandle::with_config(root.clone(), server.config());
        handle.set_autonomous_drain(true);
        let cards = handle.root_pending_cards(&router_id);
        assert_eq!(cards.len(), 1);
        if restart {
            handle.set_before_card_resume_submit_hook(Some(Arc::new(
                |_session, _card| Err("INJECTED_CRASH_AFTER_LOCK"),
            )));
        }
        let clicked = handle.apply_card_action(CardAction::ResolveCard {
            session_id: router_id.clone(),
            card_id: "card-cross".into(),
            selection: CardSelection::Disambiguate {
                object_ids: vec![cand_docs.candidate_id],
            },
        });
        if revoked {
            assert_eq!(clicked, Err("project.folder_unavailable"));
            assert_eq!(worker_runs.load(Ordering::SeqCst), 0);
            assert!(!handle.has_busy_session());
            assert_eq!(handle.root_pending_cards(&router_id).len(), 1);
            assert!(!flowy_core::fs::exists(&project_a).unwrap());
            assert_eq!(
                std::fs::read_to_string(project_b.join("docs/spec.md"))
                    .unwrap(),
                "spec v1\n"
            );
            let engine = lock(&handle.inner.engine).clone().unwrap();
            assert!(engine.sessions().into_iter().all(|rec| {
                rec.role != SessionRole::Worker
                    || rec.root_session_id.as_deref()
                        != Some(router_id.as_str())
            }));
            drop(engine);
            drop(handle);
        } else if restart {
            assert_eq!(clicked, Err("INJECTED_CRASH_AFTER_LOCK"));
            let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
            let rec =
                idx.sessions.iter().find(|rec| rec.id == router_id).unwrap();
            let staged = rec
                .pending_card_resolution
                .as_ref()
                .expect("selected card staged before crash");
            let expected_root =
                crate::resolve_safe_local_dir(&project_a).unwrap();
            assert_eq!(
                staged.scoped_target_lock.as_ref().unwrap().workspace_root,
                expected_root,
                "staged target lock must belong to original project A"
            );
            assert_eq!(
                staged.origin_message_id.as_deref(),
                Some(origin.as_str())
            );
            drop(idx);
            drop(handle);
            let reopened =
                AgentHandle::with_config(root.clone(), server.config());
            reopened.set_autonomous_drain(true);
            wait_until(
                Duration::from_secs(8),
                || {
                    worker_runs.load(Ordering::SeqCst) == 1
                        && !reopened.has_busy_session()
                        && std::fs::read_to_string(
                            project_a.join("docs/spec.md"),
                        )
                        .is_ok_and(|body| body.contains("spec v2"))
                },
                "restarted card resume executes in original project A",
            );
            assert_eq!(
                std::fs::read_to_string(project_a.join("docs/spec.md"))
                    .unwrap(),
                "spec v2\n"
            );
            assert_eq!(
                std::fs::read_to_string(project_a.join("old/spec.md")).unwrap(),
                "spec v1\n"
            );
            assert_eq!(
                std::fs::read_to_string(project_b.join("docs/spec.md"))
                    .unwrap(),
                "spec v1\n"
            );
            assert_eq!(
                std::fs::read_to_string(project_b.join("old/spec.md")).unwrap(),
                "spec v1\n"
            );
            let engine = lock(&reopened.inner.engine).clone().unwrap();
            let workers: Vec<_> = engine
                .sessions()
                .into_iter()
                .filter(|rec| {
                    rec.role == SessionRole::Worker
                        && rec.root_session_id.as_deref()
                            == Some(router_id.as_str())
                })
                .collect();
            assert_eq!(
                workers.len(),
                1,
                "exactly one Worker for selected card"
            );
            assert_eq!(worker_runs.load(Ordering::SeqCst), 1);
            assert!(matches!(
                workers[0].origin,
                flowy_agent_core::SessionOrigin::Project { ref project_id }
                    if project_id.as_deref() == Some("alpha")
            ));
            assert_eq!(
                workers[0].workspace.as_ref().unwrap().root,
                crate::resolve_safe_local_dir(&project_a).unwrap()
            );
            drop(engine);
            drop(reopened);
        } else {
            assert!(clicked.is_ok(), "normal selection: {clicked:?}");
            wait_until(
                Duration::from_secs(8),
                || {
                    worker_runs.load(Ordering::SeqCst) == 1
                        && !handle.has_busy_session()
                        && std::fs::read_to_string(
                            project_a.join("docs/spec.md"),
                        )
                        .is_ok_and(|body| body.contains("spec v2"))
                },
                "normal selected card resolves to project A",
            );
            assert_eq!(
                std::fs::read_to_string(project_a.join("docs/spec.md"))
                    .unwrap(),
                "spec v2\n"
            );
            assert_eq!(
                std::fs::read_to_string(project_b.join("docs/spec.md"))
                    .unwrap(),
                "spec v1\n"
            );
            let engine = lock(&handle.inner.engine).clone().unwrap();
            let worker = engine
                .sessions()
                .into_iter()
                .find(|rec| {
                    rec.role == SessionRole::Worker
                        && rec.root_session_id.as_deref()
                            == Some(router_id.as_str())
                })
                .expect("one dispatched Worker");
            assert_eq!(
                worker.workspace.as_ref().unwrap().root,
                crate::resolve_safe_local_dir(&project_a).unwrap()
            );
            drop(engine);
            drop(handle);
        }
        if !revoked {
            let recorded = server.recorded();
            assert!(
                recorded
                    .iter()
                    .any(|req| req.last_user.contains("[CardChoiceConfirmed]"))
            );
            for req in &recorded {
                for field in [
                    req.last_user.as_str(),
                    req.system_prompt.as_str(),
                    req.dynamic_context_tail.as_deref().unwrap_or(""),
                    req.last_tool_result.as_deref().unwrap_or(""),
                ] {
                    assert!(
                        !field.contains("beta-secret-project"),
                        "outbound model request for A must not carry B workspace content/path: {field}"
                    );
                }
            }
            assert_eq!(worker_runs.load(Ordering::SeqCst), 1);
        }
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn round2_t02_router_prompt_exposes_classification_and_revise_targets() {
    let root = temp_dir("round2-t02-classify");
    let handle = AgentHandle::new(root.to_path_buf());
    let router_id = handle.create_router_session().unwrap();
    let prompt = super::router::build_router_system_prompt(
        &handle.inner,
        &router_id,
        false,
    );
    assert!(
        prompt.contains("Office Skill")
            && prompt.contains("needs_verification")
            && prompt.contains("missing_items")
    );
    assert!(
        prompt.contains("(0c) `ChildWorksReadOnlySnapshot`") && prompt
            .contains("Prefer `dispatch_work` with the unique in-scope `target_work_id`")
            && prompt.contains("if target missing or snapshot partial, check `query_work_status` once first")
            && prompt.contains("control_work(action=\"revise\"")
            && prompt.contains("ask_user_choice"),
        "Router system prompt must instruct distinguishing revise / add / independent / ambiguous targets: {prompt}"
    );
}

#[test]
fn round2_t05_dependency_before_claim_after_deliver_and_failure_gates() {
    use flowy_agent_core::{DependencyMode, WorkDependencySpec};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = temp_dir("round2-t05-dep-cases");
    let gate = PromptGate::new();
    let w_a_slot = Arc::new(Mutex::new(String::new()));
    let w_f_slot = Arc::new(Mutex::new(String::new()));
    let b_before_claim_runs = Arc::new(AtomicUsize::new(0));
    let w_a_slot_c = Arc::clone(&w_a_slot);
    let w_f_slot_c = Arc::clone(&w_f_slot);
    let b_before_claim_runs_c = Arc::clone(&b_before_claim_runs);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "Case1: 启动 A v1"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t05-a1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "t05-a-v1", "mode": "read_write", "request_id": "req-t05-a1"}),
                    )]);
                }
                if req.last_user == "Case1: B 在 A 修订期间排队"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-b1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-b-before-claim",
                            "mode": "read_write",
                            "request_id": "req-t05-b1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                if req.last_user == "Case3: E 先交付 10月"
                    && req.last_tool_result.is_none()
                {
                    let w_a = w_a_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-e1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-e-after-deliver",
                            "mode": "read_write",
                            "request_id": "req-t05-e1",
                            "depends_on_work_id": w_a,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                if req.last_user == "FailureCase: 启动会失败的前驱 F"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t05-f1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "t05-fail-pred", "mode": "read_write", "request_id": "req-t05-f1"}),
                    )]);
                }
                if req.last_user == "FailureCase: D 依赖失败的 F"
                    && req.last_tool_result.is_none()
                {
                    let w_f = w_f_slot_c.lock().unwrap().clone();
                    return MockReply::ToolCalls(vec![(
                        "c-t05-d1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t05-d-after-fail",
                            "mode": "read_write",
                            "request_id": "req-t05-d1",
                            "depends_on_work_id": w_f,
                            "dependency_mode": "current_valid"
                        }),
                    )]);
                }
                return MockReply::Text("已收到并安排。".into());
            }

            let worker_out = |filename: &str| {
                let out_dir = req.turn_output_dir().unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            if req.last_user.contains("t05-a-v1") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta1-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a1.md"), "content": "8月基线"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta1-p".into(),
                        "publish_file".into(),
                        json!({"path": "a1.md", "delivery_key": "t05-a-v1", "display_name": "A基线-8月.md"}),
                    )]);
                }
                return MockReply::Text("A v1 8月完成".into());
            }
            if req.last_user.contains("t05-a-v2-10月") {
                g.record_arrival("t05-a-v2-started");
                g.enter_and_wait("t05-a-v2-hold");
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta2-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a2.md"), "content": "10月修订"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta2-p".into(),
                        "publish_file".into(),
                        json!({"path": "a2.md", "delivery_key": "t05-a-v2", "display_name": "A修订-10月.md"}),
                    )]);
                }
                return MockReply::Text("A v2 10月完成".into());
            }
            if req.last_user.contains("t05-a-v3-11月") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "ta3-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("a3.md"), "content": "11月修订"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "ta3-p".into(),
                        "publish_file".into(),
                        json!({"path": "a3.md", "delivery_key": "t05-a-v3", "display_name": "A修订-11月.md"}),
                    )]);
                }
                return MockReply::Text("A v3 11月完成".into());
            }
            if req.last_user.contains("t05-b-before-claim") {
                b_before_claim_runs_c.fetch_add(1, Ordering::SeqCst);
                let has_10m = req
                    .dynamic_context_tail
                    .as_deref()
                    .is_some_and(|t| t.contains("A修订-10月.md"));
                assert!(
                    has_10m,
                    "revise before claim MUST wait for A v2 and bind directly to 10月 deliverables! tail={:?}",
                    req.dynamic_context_tail
                );
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "tb-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("b.pdf"), "content": "%PDF-1.4\n10月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "tb-p".into(),
                        "publish_file".into(),
                        json!({"path": "b.pdf", "delivery_key": "t05-b-10m", "display_name": "B首次即10月.pdf"}),
                    )]);
                }
                return MockReply::Text("B 首次即基于 10月 交付".into());
            }
            if req.last_user.contains("t05-e-after-deliver") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "te-w".into(),
                        "write_file".into(),
                        json!({"path": worker_out("e.pdf"), "content": "%PDF-1.4\nE-10月"}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "te-p".into(),
                        "publish_file".into(),
                        json!({"path": "e.pdf", "delivery_key": "t05-e-10m", "display_name": "E已交付-10月.pdf"}),
                    )]);
                }
                return MockReply::Text("E 基于 10月 已交付".into());
            }
            if req.last_user.contains("t05-fail-pred") {
                return MockReply::HttpStatus(
                    400,
                    "{\"error\":{\"message\":\"fatal deterministic failure\"}}"
                        .into(),
                );
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    let other_router_id = handle.create_router_session().unwrap();

    // Case 1: Revise A (v1 -> v2) before B is claimed: A starts v2 and holds,
    // B is dispatched depending on CurrentValid A while A v2 is still running.
    // B MUST stay queued until A v2 finishes and run strictly once using 10月.
    handle
        .submit_router_message(&router_id, 50601, "Case1: 启动 A v1")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle
                .child_works(&router_id)
                .iter()
                .any(|w| w.state == ChildWorkState::Delivered)
        },
        "A v1 delivered",
    );
    let w_a = handle.child_works(&router_id)[0].work_id.clone();
    *w_a_slot.lock().unwrap() = w_a.clone();

    // Validation checks: reject cross-root, missing/zero pinned_version, self-dep
    let cross_root = handle.inner.dispatch_work_from_router(
        &other_router_id,
        super::router::DispatchWorkRequest {
            brief: "bad-cross".into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            completes_request: true,
            dependency: Some(WorkDependencySpec {
                depends_on_work_id: w_a.clone(),
                mode: DependencyMode::CurrentValid,
                pinned_version: None,
            }),
            ..Default::default()
        },
    );
    assert!(
        cross_root.is_err(),
        "cross-root dependency must be rejected"
    );
    let zero_pin = handle.inner.dispatch_work_from_router(
        &router_id,
        super::router::DispatchWorkRequest {
            brief: "bad-pin-0".into(),
            requested_mode: Some(WorkAccessMode::ReadOnly),
            target_work_id: None,
            target_object_ids: Vec::new(),
            expected_files: Vec::new(),
            request_id: None,
            call_id: None,
            caller_submission_id: None,
            completes_request: true,
            dependency: Some(WorkDependencySpec {
                depends_on_work_id: w_a.clone(),
                mode: DependencyMode::PinnedVersion,
                pinned_version: Some(0),
            }),
            ..Default::default()
        },
    );
    assert!(zero_pin.is_err(), "pinned_version == 0 must be rejected");

    // Start revising A to 10月 and pause A v2 before it finishes; submit B now!
    handle
        .revise_work(&router_id, &w_a, "t05-a-v2-10月", "req-t05-a-v2")
        .unwrap();
    gate.wait_for_key("t05-a-v2-started", Duration::from_secs(5));
    handle
        .submit_router_message(&router_id, 50602, "Case1: B 在 A 修订期间排队")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle.child_works(&router_id).len() == 2
                && !handle.session_status(&router_id).is_busy()
        },
        "B dispatched while A v2 runs",
    );
    assert_eq!(
        b_before_claim_runs.load(Ordering::SeqCst),
        0,
        "B must remain queued until A v2 finishes"
    );
    gate.release("t05-a-v2-hold");
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("B首次即10月.pdf")
                })
        },
        "B ran once directly against A v2",
    );
    assert!(
        b_before_claim_runs.load(Ordering::SeqCst) >= 1,
        "B must run against A v2"
    );

    // Case 3 (post-delivery A revision): E commits E已交付-10月.pdf; THEN A revises to v3 (11月).
    // Already-delivered E MUST retain its v2 artifact without stale overwrite.
    handle
        .submit_router_message(&router_id, 50603, "Case3: E 先交付 10月")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("E已交付-10月.pdf")
                })
        },
        "E delivered before A v3 revision",
    );
    handle
        .revise_work(&router_id, &w_a, "t05-a-v3-11月", "req-t05-a-v3")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && store.list().unwrap_or_default().iter().any(|a| {
                    a.manifest.receipt.display_name.contains("A修订-11月.md")
                })
        },
        "A v3 finished after E already delivered",
    );
    let e_count = store
        .list()
        .unwrap()
        .iter()
        .filter(|a| {
            a.manifest.receipt.display_name.contains("E已交付-10月.pdf")
        })
        .count();
    assert_eq!(
        e_count, 1,
        "delivered E artifact must remain preserved once"
    );

    // Failed predecessor F -> dependent D deterministically settles `failed` instead of hanging queued
    handle
        .submit_router_message(
            &router_id,
            50604,
            "FailureCase: 启动会失败的前驱 F",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .any(|w| w.state == ChildWorkState::Failed)
        },
        "predecessor F settled failed",
    );
    let w_f = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Failed)
        .unwrap()
        .work_id;
    *w_f_slot.lock().unwrap() = w_f.clone();
    handle
        .submit_router_message(&router_id, 50605, "FailureCase: D 依赖失败的 F")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| {
                    w.work_id != w_f && w.state == ChildWorkState::Failed
                })
        },
        "dependent D fails deterministically when predecessor F failed",
    );
}

#[test]
fn s2_t2_counterexamples_isolation_dedup_stale_version_and_identical_prompts() {
    let root = temp_dir("s2-t2-counterexamples");
    let gate = PromptGate::new();
    let announce_calls = Arc::new(AtomicUsize::new(0));
    let ac = Arc::clone(&announce_calls);
    let dup_seq = Arc::new(AtomicUsize::new(0));
    let dup_c = Arc::clone(&dup_seq);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "问题A并发子任务"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-a1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "subtask-a1", "mode": "read_only", "request_id": "req-t2-a1"}),
                        ),
                        (
                            "c-a2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "subtask-a2", "mode": "read_only", "request_id": "req-t2-a2"}),
                        ),
                    ]);
                }
                if req.last_user == "问题B独立简单查询"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-b".into(),
                        "dispatch_work".into(),
                        json!({"brief": "subtask-b-simple", "mode": "read_only", "request_id": "req-t2-b"}),
                    )]);
                }
                if req.last_user == "请核对今天销量"
                    && req.last_tool_result.is_none()
                {
                    let count = dup_c.fetch_add(1, Ordering::SeqCst) + 1;
                    let req_id = format!("req-dup-{count}");
                    let brief = format!("dup-sales-{count}");
                    return MockReply::ToolCalls(vec![(
                        format!("c-dup-{count}"),
                        "dispatch_work".into(),
                        json!({"brief": brief, "mode": "read_only", "request_id": req_id}),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    ac.fetch_add(1, Ordering::SeqCst);
                    g.enter_and_wait("t2-summary-hold");
                    return MockReply::Text(
                        "汇总结论：A 的两路子任务（ALPHA-11 与 ALPHA-22）均已核对完成。".into(),
                    );
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("subtask-a1") {
                g.enter_and_wait("t2-a1-hold");
                return MockReply::Text(
                    "结果 ALPHA-11（来源：https://example.test/a1 截至：2026-11-30 10:00 缺项：分仓库存）".into(),
                );
            }
            if req.last_user.contains("subtask-a2") {
                g.enter_and_wait("t2-a2-hold");
                return MockReply::Text(
                    "结果 ALPHA-22（来源：https://example.test/a2）".into(),
                );
            }
            if req.last_user.contains("subtask-b-simple") {
                g.enter_and_wait("t2-b-hold");
                return MockReply::Text(
                    "结果 BETA-SIMPLE（来源：https://example.test/b 截至：2026-11-30 11:00）".into(),
                );
            }
            if req.last_user.contains("subtask-c-simple") {
                return MockReply::Text(
                    "结果 GAMMA-SIMPLE（来源：https://example.test/c）".into(),
                );
            }
            if req.last_user.contains("dup-sales-") {
                let n = if req.last_user.contains("dup-sales-1") {
                    "销量=100"
                } else {
                    "销量=200"
                };
                return MockReply::Text(n.into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    // 1) Launch multi-worker A AND B while their Workers pause at gates,
    //    then settle A's workers first so A enters optional summary (hung on gate).
    handle
        .submit_router_message(&router_id, 63001, "问题A并发子任务")
        .unwrap();
    gate.wait_for_key("t2-a1-hold", Duration::from_secs(6));
    gate.wait_for_key("t2-a2-hold", Duration::from_secs(6));
    wait_idle(&handle, &router_id, "router dispatched A workers");

    handle
        .submit_router_message(&router_id, 63002, "问题B独立简单查询")
        .unwrap();
    gate.wait_for_key("t2-b-hold", Duration::from_secs(6));
    wait_idle(&handle, &router_id, "router dispatched B worker");

    gate.release("t2-a1-hold");
    gate.release("t2-a2-hold");
    gate.wait_for_key("t2-summary-hold", Duration::from_secs(6));
    wait_until(
        Duration::from_secs(6),
        || {
            let h = handle.chat_history();
            h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-11"))
            }) && h.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-22"))
            })
        },
        "A raw results visible while optional summary is hung",
    );

    // Counterexample 1: While A's optional summary is STILL hung, B completes
    // its simple single-worker run and appears IMMEDIATELY under B with 0 extra WorkEventBatch calls!
    let calls_during_a_hold = announce_calls.load(Ordering::SeqCst);
    gate.release("t2-b-hold");
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE"))
            })
        },
        "B result immediately visible under B while A summary still hung",
    );
    let h_mid = handle.chat_history();
    let idx_user_b = h_mid
        .rows
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text == "问题B独立简单查询"))
        .expect("user B row");
    assert!(
        h_mid.rows[..idx_user_b].iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("ALPHA-11"))
        }),
        "A results must sit strictly before User B"
    );
    assert!(
        h_mid.rows[idx_user_b..].iter().any(|l| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE") && text.contains("https://example.test/b"))
        }),
        "B result & source must sit under User B"
    );
    assert_eq!(
        announce_calls.load(Ordering::SeqCst),
        calls_during_a_hold,
        "simple single-worker B must incur 0 WorkEventBatch LLM calls"
    );

    // Release A's summary gate -> ONE cohesive synthesized summary replaces A's multiple lines while keeping sources/missing items!
    gate.release("t2-summary-hold");
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(
                    l,
                    ChatLine::Assistant { text, .. }
                        if text.contains("汇总结论：A 的两路子任务")
                            && text.contains("https://example.test/a1")
                            && text.contains("https://example.test/a2")
                            && text.contains("分仓库存")
                )
            })
        },
        "A summary settled preserving all underlying sources & missing items",
    );

    // Counterexample 2: Duplicate announcement notification produces 0 duplicate final bubbles.
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    let rec_now = engine.session(&router_id).unwrap();
    let origin_b = rec_now
        .question_results
        .iter()
        .find(|r| r.body.contains("BETA-SIMPLE"))
        .cloned()
        .expect("result B");
    let worker_b_id = origin_b.worker_id.clone();
    super::work_events::push_work_event(
        &handle.inner.state,
        &router_id,
        super::work_events::WorkEvent {
            worker_id: worker_b_id.clone(),
            submission_id: origin_b.submission_id.clone(),
            contract_revision: Some(origin_b.contract_revision),
            origin_message_id: origin_b.origin_message_id.clone(),
            result_key: Some(origin_b.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now_ms(),
        },
    );
    super::work_events::schedule_router_inbox_flush(&handle.inner, &router_id);
    std::thread::sleep(Duration::from_millis(120));
    let beta_count = handle
        .chat_history()
        .rows
        .iter()
        .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-SIMPLE")))
        .count();
    assert_eq!(
        beta_count, 1,
        "duplicate notification must render strictly 1 B bubble"
    );

    // Counterexample 3: Late stale v1 summary after v2 result commits is rejected & discarded.
    let origin_b_id = origin_b.origin_message_id.clone().expect("origin B id");
    let v2_record = flowy_agent_core::QuestionResultRecord {
        result_key: origin_b.result_key.clone(),
        origin_message_id: Some(origin_b_id.clone()),
        worker_id: worker_b_id,
        worker_title: origin_b.worker_title.clone(),
        receipt_id: origin_b.receipt_id.clone(),
        attempt_id: origin_b.attempt_id.clone(),
        submission_id: Some("submission-v2-override".into()),
        contract_revision: origin_b.contract_revision + 1,
        body: "v2最新结果：BETA-V2（来源：https://example.test/b-v2）".into(),
        sources: vec!["https://example.test/b-v2".into()],
        data_timestamp: None,
        missing_items: Vec::new(),
        artifact_ids: Vec::new(),
        is_error: false,
        updated_at_ms: now_ms(),
        legacy_fallback: false,
        delivered_to_chat: true,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    assert!(
        engine
            .record_question_result(&router_id, v2_record)
            .unwrap()
    );
    let stale_accepted = engine
        .record_question_summary(
            &router_id,
            &origin_b_id,
            &[(origin_b.result_key.clone(), origin_b.contract_revision)],
            "过期v1总结不应覆盖新版".into(),
        )
        .unwrap();
    assert!(
        !stale_accepted,
        "stale lower-revision summary must be discarded after v2 commits"
    );
    let h_v2 = handle.chat_history();
    assert!(h_v2.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-V2"))
    }));
    assert!(!h_v2.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("过期v1总结"))
    }));

    // Counterexample 4: Two identical-text sequential requests produce separate anchored results.
    handle
        .submit_router_message(&router_id, 63003, "请核对今天销量")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
            })
        },
        "first identical prompt settles",
    );
    handle
        .submit_router_message(&router_id, 63004, "请核对今天销量")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            handle.chat_history().rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
            })
        },
        "second identical prompt settles independently",
    );
    let router_record = engine.session(&router_id).unwrap();
    let dup_results: Vec<_> = router_record
        .question_results
        .iter()
        .filter(|r| r.body.contains("销量=100") || r.body.contains("销量=200"))
        .collect();
    assert_eq!(dup_results.len(), 2);
    wait_until(
        Duration::from_secs(6),
        || {
            dup_results.iter().all(|r| {
                r.receipt_id
                    .as_deref()
                    .and_then(|id| handle.receipt_state(id))
                    == Some(ReceiptState::Completed)
            }) && !handle.has_busy_session()
                && lock(&handle.inner.state.router_inboxes)
                    .get(&router_id)
                    .is_none_or(|inbox| {
                        inbox.events.is_empty()
                            && !inbox.flush_scheduled
                            && !inbox.announcement_in_flight
                    })
        },
        "identical prompts and prior announcements settled",
    );
    // A can still have another announcement in flight while both results
    // arrive. Inspect the batch's Worker IDs to check the matching prompts.
    for request in server.recorded() {
        if request.last_user.starts_with("[WorkEventBatch]") {
            for result in &dup_results {
                let prefix = format!("- work_id={} ", result.worker_id);
                assert!(
                    !request
                        .last_user
                        .lines()
                        .any(|line| line.starts_with(&prefix)),
                    "identical simple sequential prompts need 0 WorkEventBatch calls"
                );
            }
        }
    }

    let h_final = handle.chat_history();
    let dup_turns: Vec<usize> = h_final
        .rows
        .iter()
        .enumerate()
        .filter_map(|(i, l)| {
            matches!(l, ChatLine::User { text, .. } if text == "请核对今天销量")
                .then_some(i)
        })
        .collect();
    assert_eq!(dup_turns.len(), 2);
    assert!(h_final.rows[dup_turns[0]..dup_turns[1]].iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
    }));
    assert!(h_final.rows[dup_turns[1]..].iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
    }));

    // Cold reopen preserves exact summary, v2 result, and both identical turns without re-execution!
    drop(engine);
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.select_session(&router_id).unwrap();
    let h_reopen = reopened.chat_history();
    assert_eq!(
        h_reopen
            .rows
            .iter()
            .filter(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("BETA-V2")))
            .count(),
        1
    );
    assert!(!h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("过期v1总结"))
    }));
    assert!(h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=100"))
    }));
    assert!(h_reopen.rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("销量=200"))
    }));
}

#[test]
fn s2_t3_copy_hygiene_strips_internal_ids_and_sandbox_paths_preserving_code_and_urls_in_zh_and_en()
 {
    let zh_raw = concat!(
        "[WorkEventBatch] 后台 Worker 已在 C:\\Users\\alice\\AppData\\Local\\Temp\\flowy-test\\sessions\\workspaces\\w-1700000000123\\docs/report.md ",
        "保存结果 (work_id=w-1700000000123, rcpt-019a2b3c4d5e, submission-00000000000000000000000000000001)，来源：https://example.test/zh?ok=1\n\n",
        "```bash\n",
        "cargo test --locked -p flowy-studio\n",
        "```"
    );
    let zh_clean = super::work_events::sanitize_user_facing_text(zh_raw);
    assert!(!zh_clean.contains("Worker"));
    assert!(!zh_clean.contains("WorkEventBatch"));
    assert!(!zh_clean.contains("w-1700000000123"));
    assert!(!zh_clean.contains("rcpt-019a2b3c4d5e"));
    assert!(!zh_clean.contains("submission-0000"));
    assert!(!zh_clean.contains("AppData\\Local\\Temp"));
    assert!(zh_clean.contains("docs/report.md"), "zh clean={zh_clean}");
    assert!(zh_clean.contains("https://example.test/zh?ok=1"));
    assert!(zh_clean.contains("cargo test --locked -p flowy-studio"));

    let en_raw = concat!(
        "The background worker saved /tmp/flowy-qa/sessions/workspaces/w-1700000000999/reports/q4_summary.csv ",
        "(receipt_id: rcpt-9999aaaa8888, w-1700000000999) from https://example.test/en.\n\n",
        "```sh\n",
        "echo \"check docs/report.md\"\n",
        "```"
    );
    let en_clean = super::work_events::sanitize_user_facing_text(en_raw);
    assert!(!en_clean.contains("background worker"));
    assert!(!en_clean.contains("w-1700000000999"));
    assert!(!en_clean.contains("rcpt-9999aaaa8888"));
    assert!(!en_clean.contains("/tmp/flowy-qa"));
    assert!(
        en_clean.contains("reports/q4_summary.csv"),
        "en clean={en_clean}"
    );
    assert!(en_clean.contains("https://example.test/en"));
    assert!(en_clean.contains("echo \"check docs/report.md\""));
}

#[test]
fn s2_t2c_oversize_binary_missing_running_and_announcement_restrictions() {
    let root = temp_dir("s2-t2c-modes");
    let gate = PromptGate::new();
    let big_step = Arc::new(AtomicUsize::new(0));
    let big_step_srv = Arc::clone(&big_step);
    let bin_step = Arc::new(AtomicUsize::new(0));
    let bin_step_srv = Arc::clone(&bin_step);
    let huge_body =
        "# 超大简报\n".to_owned() + &"正文一行内容。\n".repeat(5_000);
    let huge_srv = huge_body;

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            let worker_out = |filename: &str| {
                let out_dir = req.turn_output_dir().unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user == "make-huge"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-huge".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write huge.md",
                            "expected_files": ["huge.md"],
                            "mode": "read_write",
                            "request_id": "req-t2c-huge"
                        }),
                    )]);
                }
                if req.last_user == "make-bin" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-bin".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write report.pdf",
                            "expected_files": ["report.pdf"],
                            "mode": "read_write",
                            "request_id": "req-t2c-bin"
                        }),
                    )]);
                }
                if req.last_user == "make-running"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-run".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "slow-running-task",
                            "mode": "read_only",
                            "request_id": "req-t2c-run"
                        }),
                    )]);
                }
                if req.last_user == "make-empty"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-empty".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "fail-empty",
                            "expected_files": ["none.md"],
                            "mode": "read_write",
                            "request_id": "req-t2c-empty"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("write huge.md") {
                let n = big_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "w-h1".into(),
                        "write_file".into(),
                        json!({ "path": worker_out("huge.md"), "content": huge_srv }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "w-h2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "huge.md",
                            "delivery_key": "k-huge",
                            "display_name": "huge.md"
                        }),
                    )]);
                }
                return MockReply::Text("已生成超大简报 huge.md。".into());
            }
            if req.last_user.contains("slow-running-task") {
                g.enter_and_wait("t2c-running-gate");
                return MockReply::Text("finished after gate".into());
            }
            if req.last_user.contains("write report.pdf") {
                let n = bin_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "w-b1".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("report.pdf"),
                            "content": "%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n"
                        }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "w-b2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "report.pdf",
                            "delivery_key": "k-pdf",
                            "display_name": "report.pdf"
                        }),
                    )]);
                }
                return MockReply::Text("已生成 PDF 文件 report.pdf。".into());
            }
            MockReply::Text(String::new())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let rt = tokio::runtime::Runtime::new().unwrap();

    let test_ctx = |router_id: &str| flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some(router_id.to_owned()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };

    // 1. Check announcement & user-turn schemas stay byte-identical (preserving
    //    L0 KV cache prefix) while execution + PreToolHook physically enforce
    //    announcement restrictions (`ARTIFACT_READ_DISALLOWED` & `ANNOUNCEMENT_TOOL_FORBIDDEN`).
    let rid_ann = handle.create_router_session().unwrap();
    let ann_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_ann.clone(),
        true,
    );
    let q_tool_ann = ann_reg.get("query_work_status").unwrap();
    let user_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_ann.clone(),
        false,
    );
    let q_tool_user = user_reg.get("query_work_status").unwrap();
    let user_props = q_tool_user.parameters["properties"].as_object().unwrap();
    assert!(
        user_props.contains_key("work_id")
            && user_props.contains_key("artifact_id")
            && user_props.contains_key("include_full_text")
            && !user_props.contains_key("read_request_id"),
        "user-turn schema must omit deprecated read_request_id: {user_props:?}"
    );
    assert_eq!(
        q_tool_ann.parameters, q_tool_user.parameters,
        "announcement and user-turn query_work_status schemas must stay byte-identical for KV cache reuse"
    );
    let ann_hook = super::router::build_announcement_pre_tool_hook();
    assert_eq!(
        ann_hook("c-q", "query_work_status", &json!({})),
        flowy_agent_core::PreToolDecision::Allow
    );
    for forbidden in [
        "dispatch_work",
        "control_work",
        "ask_user_choice",
        "inspect_file",
        "schedule_plan",
        "search_history",
        "read_history",
        "write_plan",
    ] {
        assert!(matches!(
            ann_hook("c-forbid", forbidden, &json!({})),
            flowy_agent_core::PreToolDecision::Deny { ref reason }
                if reason.contains("ANNOUNCEMENT_TOOL_FORBIDDEN")
        ));
    }
    let ann_res = rt.block_on((q_tool_ann.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "ann-q".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true }),
        },
        test_ctx(&rid_ann),
    ));
    assert!(matches!(
        &ann_res,
        flowy_agent_core::ToolExecutionResult::Error { code, .. }
            if code == "ARTIFACT_READ_DISALLOWED"
    ));
    let ann_legacy_res = rt.block_on((q_tool_ann.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "ann-q-legacy".into(),
            name: "query_work_status".into(),
            arguments: json!({ "read_request_id": "req-legacy" }),
        },
        test_ctx(&rid_ann),
    ));
    assert!(matches!(
        &ann_legacy_res,
        flowy_agent_core::ToolExecutionResult::Error { code, .. }
            if code == "ARTIFACT_READ_DISALLOWED"
    ));

    // 2. Empty/missing deliverable -> "chat.no_full_text_available"
    let rid_empty = handle.create_router_session().unwrap();
    handle.select_session(&rid_empty).unwrap();
    handle
        .submit_router_message(&rid_empty, 66101, "make-empty")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_empty)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Failed)
        },
        "empty worker settled",
    );
    let empty_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_empty.clone(),
        false,
    );
    let q_empty = empty_reg.get("query_work_status").unwrap();
    let empty_out = rt.block_on((q_empty.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-empty".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-none" }),
        },
        test_ctx(&rid_empty),
    ));
    let empty_json = match empty_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for empty check, got {other:?}")
        }
    };
    assert_eq!(empty_json["delivery_mode"], "none");
    assert_eq!(empty_json["localized_key"], "chat.no_full_text_available");
    assert!(handle.session_lines(&rid_empty).iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text == "chat.no_full_text_available")
    }));

    // 3. Oversize >64 KiB .md -> "open_original_card" + ChatLine::Artifact card
    let rid_huge = handle.create_router_session().unwrap();
    handle.select_session(&rid_huge).unwrap();
    handle
        .submit_router_message(&rid_huge, 66102, "make-huge")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_huge)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "huge.md delivered",
    );
    let huge_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_huge.clone(),
        false,
    );
    let q_huge = huge_reg.get("query_work_status").unwrap();
    let huge_out = rt.block_on((q_huge.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-huge".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-huge" }),
        },
        test_ctx(&rid_huge),
    ));
    let huge_json = match huge_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for huge check, got {other:?}")
        }
    };
    assert_eq!(huge_json["delivery_mode"], "open_original_card");
    assert_eq!(huge_json["artifact"]["display_name"], "huge.md");
    assert!(handle.chat_history().rows.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text == "chat.full_text_truncated_open_file:huge.md")
    }));

    // 4. Non-text PDF deliverable -> "open_original_card"
    let rid_bin = handle.create_router_session().unwrap();
    handle.select_session(&rid_bin).unwrap();
    handle
        .submit_router_message(&rid_bin, 66103, "make-bin")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&rid_bin)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "report.pdf delivered",
    );
    let bin_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_bin.clone(),
        false,
    );
    let q_bin = bin_reg.get("query_work_status").unwrap();
    let bin_out = rt.block_on((q_bin.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-bin".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-bin" }),
        },
        test_ctx(&rid_bin),
    ));
    let bin_json = match bin_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for pdf check, got {other:?}")
        }
    };
    assert_eq!(bin_json["delivery_mode"], "open_original_card");
    assert_eq!(bin_json["artifact"]["display_name"], "report.pdf");

    // 5. Running task -> "in_progress" (zero false empty-brief message)
    let rid_run = handle.create_router_session().unwrap();
    handle.select_session(&rid_run).unwrap();
    handle
        .submit_router_message(&rid_run, 66104, "make-running")
        .unwrap();
    gate.wait_for_key("t2c-running-gate", Duration::from_secs(5));
    let run_reg = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        rid_run.clone(),
        false,
    );
    let q_run = run_reg.get("query_work_status").unwrap();
    let run_out = rt.block_on((q_run.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "u-run".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-run" }),
        },
        test_ctx(&rid_run),
    ));
    let run_json = match run_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for in-progress check, got {other:?}")
        }
    };
    assert_eq!(run_json["delivery_mode"], "in_progress");
    assert_eq!(run_json["pasted_to_chat"], false);
    gate.release("t2c-running-gate");
    wait_idle(&handle, &rid_run, "running task settled after release");
}

#[test]
fn s2_t2c_counterexamples_cross_root_stale_revision_corrupt_trashed_never_guess()
 {
    let root = temp_dir("s2-t2c-security-counterexamples");
    let gate = PromptGate::new();
    let v1_step = Arc::new(AtomicUsize::new(0));
    let v1_step_srv = Arc::clone(&v1_step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req.turn_output_dir().unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_tool_result.is_none()
                    && req.last_user == "root-a-task"
                {
                    return MockReply::ToolCalls(vec![(
                        "ca".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write secret_a.md",
                            "expected_files": ["secret_a.md"],
                            "mode": "read_write",
                            "request_id": "req-ra"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none()
                    && req.last_user == "root-b-task"
                {
                    return MockReply::ToolCalls(vec![(
                        "cb".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "write public_b.md",
                            "expected_files": ["public_b.md"],
                            "mode": "read_write",
                            "request_id": "req-rb"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("write secret_a.md") {
                let n = v1_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "wa-w".into(),
                        "write_file".into(),
                        json!({ "path": worker_out("secret_a.md"), "content": "ROOT A SECRET" }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "wa-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "secret_a.md",
                            "delivery_key": "k-ra",
                            "display_name": "secret_a.md"
                        }),
                    )]);
                }
                return MockReply::Text("done a".into());
            }
            MockReply::Text(String::new())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let root_a = handle.create_router_session().unwrap();
    let root_b = handle.create_router_session().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();

    handle
        .submit_router_message(&root_a, 66201, "root-a-task")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&root_a)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "root A delivered secret_a.md",
    );
    let art_a =
        handle.child_works(&root_a)[0].delivered_artifact_ids[0].clone();
    let wid_a = handle.child_works(&root_a)[0].work_id.clone();

    let test_ctx = |router_id: &str| flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some(router_id.to_owned()),
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    };

    // 1. Cross-root / arbitrary-path attempts from root_b MUST fail closed!
    let reg_b = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_b.clone(),
        false,
    );
    let q_b = reg_b.get("query_work_status").unwrap();
    for bad_args in [
        json!({ "include_full_text": true, "artifact_id": art_a }),
        json!({ "include_full_text": true, "work_id": wid_a }),
        json!({ "include_full_text": true, "artifact_id": "../artifacts/secret_a.md" }),
    ] {
        let out = rt.block_on((q_b.execute)(
            flowy_agent_core::ToolCallArgs {
                call_id: "cross-read".into(),
                name: "query_work_status".into(),
                arguments: bad_args,
            },
            test_ctx(&root_b),
        ));
        assert!(out.is_error(), "cross-root/path read must fail: {out:?}");
        let txt = format!("{out:?}");
        assert!(!txt.contains("ROOT A SECRET"));
    }

    // 2. Stale revision: revise root_a's worker to v2 (empty/failed) -> art_a (v1) rejected!
    let revision = handle
        .revise_work(&root_a, &wid_a, "v2 empty revision", "req-ra-v2")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            // The Worker projection can settle before the queue receipt does.
            matches!(
                handle.receipt_state(&revision.receipt_id),
                Some(ReceiptState::Completed | ReceiptState::Dead)
            ) && !handle.has_busy_session()
                && handle
                    .child_works(&root_a)
                    .iter()
                    .find(|w| w.work_id == wid_a)
                    .is_some_and(|w| {
                        w.contract_revision == Some(2)
                            && matches!(
                                w.state,
                                ChildWorkState::Completed
                                    | ChildWorkState::Partial
                                    | ChildWorkState::Failed
                                    | ChildWorkState::Delivered
                            )
                    })
        },
        "root A v2 settled",
    );
    let reg_a = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_a.clone(),
        false,
    );
    let q_a = reg_a.get("query_work_status").unwrap();
    let stale_explicit = rt.block_on((q_a.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "stale-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_a }),
        },
        test_ctx(&root_a),
    ));
    assert!(stale_explicit.is_error());
    let stale_auto = rt.block_on((q_a.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "stale-auto".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "read_request_id": "req-stale" }),
        },
        test_ctx(&root_a),
    ));
    let stale_json = match stale_auto {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => value,
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("expected Success for stale auto check, got {other:?}")
        }
    };
    assert_eq!(stale_json["delivery_mode"], "none");

    // 3. Corrupt / Trashed check on a fresh Root C
    v1_step.store(0, Ordering::SeqCst);
    let root_c = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&root_c, 66202, "root-a-task")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&root_c)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "root C delivered",
    );
    let art_c =
        handle.child_works(&root_c)[0].delivered_artifact_ids[0].clone();
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    store.trash(&art_c).unwrap();
    let reg_c = super::router::router_tool_registry(
        Arc::downgrade(&handle.inner),
        root_c.clone(),
        false,
    );
    let q_c = reg_c.get("query_work_status").unwrap();
    let trashed_res = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "trashed-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    assert!(trashed_res.is_error());

    store.restore_from_trash(&art_c).unwrap();
    let rec_c = store.get(&art_c).unwrap().unwrap();
    let payload = root
        .join("artifacts")
        .join(&rec_c.manifest.payload_relative_path);
    let original = std::fs::read(&payload).unwrap();
    std::fs::write(&payload, vec![b'x'; original.len()]).unwrap();
    assert!(
        handle.child_works(&root_c)[0]
            .delivered_artifact_ids
            .contains(&art_c),
        "status must use delivery metadata rather than rereading every payload"
    );
    let corrupt_res = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "corrupt-read".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    assert!(corrupt_res.is_error());
    std::fs::write(&payload, original).unwrap();

    let history = flowy_agent_core::SessionIndex::path(&root);
    let backup = root.join("history-before-read.json");
    std::fs::rename(&history, &backup).unwrap();
    std::fs::create_dir(&history).unwrap();
    let failed_save = rt.block_on((q_c.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "read-with-unwritable-history".into(),
            name: "query_work_status".into(),
            arguments: json!({ "include_full_text": true, "artifact_id": art_c }),
        },
        test_ctx(&root_c),
    ));
    std::fs::remove_dir(&history).unwrap();
    std::fs::rename(&backup, &history).unwrap();
    assert!(failed_save.is_error());
    assert!(format!("{failed_save:?}").contains("ARTIFACT_RESULT_SAVE_FAILED"));
}

fn del01_delivery_server(gate: Arc<PromptGate>) -> RouterMockServer {
    let step = AtomicUsize::new(0);
    RouterMockServer::start(
        gate,
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains(
                    "stale_event_superseded(event_rev=v2,current_rev=v3)",
                ) {
                    g.record_arrival("late-v2");
                }
                return if req.last_tool_result.is_none()
                    && matches!(
                        req.last_user.as_str(),
                        "first-copy" | "short-key" | "new-copy"
                    ) {
                    MockReply::ToolCalls(vec![(
                        "dispatch-pdfs".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": req.last_user,
                            "expected_files": ["a.pdf", "b.pdf"],
                            "mode": "read_write",
                            "request_id": "req-pdfs"
                        }),
                    )])
                } else {
                    MockReply::Text("已收到".into())
                };
            }
            if req.last_tool_result.is_none() {
                step.store(0, Ordering::SeqCst);
            }
            let n = step.fetch_add(1, Ordering::SeqCst);
            let call = |tool: &str, args: Value| {
                MockReply::ToolCalls(vec![(
                    if req.last_user == "reused-call" && tool == "publish_file"
                    {
                        "pdf-new-copy-1".into()
                    } else {
                        format!("pdf-{}-{n}", req.last_user)
                    },
                    tool.into(),
                    args,
                )])
            };
            let write = |name: &str| {
                let path =
                    Path::new(req.turn_output_dir().unwrap_or(".")).join(name);
                call(
                    "write_file",
                    json!({"path": path, "content": format!("%PDF-1.4\n{name}\n%%EOF\n")}),
                )
            };
            let publish = |name: &str, key: &str| {
                call(
                    "publish_file",
                    json!({"path": name, "delivery_key": key, "display_name": name}),
                )
            };
            match (req.last_user.as_str(), n) {
                ("first-copy" | "both-copies" | "new-copy", 0) => {
                    write("b.pdf")
                }
                ("first-copy", 1 | 2) | ("both-copies", 1) => {
                    publish("b.pdf", "a")
                }
                ("both-copies", 2) | ("reused-call" | "only-a", 0) => {
                    write("a.pdf")
                }
                ("reused-call" | "only-a", 1) => publish("a.pdf", "a"),
                ("both-copies", 3) => publish("a.pdf", "z"),
                ("new-copy", 1) => publish("b.pdf", "b"),
                ("short-key", 0) => write("renamed.pdf"),
                ("short-key", 1) => publish("renamed.pdf", "a"),
                _ => MockReply::Text("已提交本轮文件".into()),
            }
        }),
    )
}

fn del01_wait_for_result(handle: &AgentHandle, router: &str, revision: u32) {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && engine.session(router).unwrap().question_results.iter().any(
                    |r| {
                        r.contract_revision == revision
                            && r.receipt_id.as_deref().is_some_and(|id| {
                                handle.receipt_state(id)
                                    == Some(ReceiptState::Completed)
                            })
                    },
                )
        },
        "Worker committed its result and settled the receipt",
    );
}

#[test]
fn reused_worker_keeps_c_scope_after_approval_without_reviving_a_or_b() {
    use super::router::DispatchWorkRequest;
    use flowy_agent_core::TurnScope;
    let root = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if !is_router_req(req) && req.last_tool_result.is_none() {
                let approved = req.last_user.contains("[ScopeApproved]");
                return MockReply::ToolCalls(vec![(
                    format!("write-c-{approved}"),
                    "write_file".into(),
                    json!({"path":"C.txt","content":"approved C"}),
                )]);
            }
            MockReply::Text("收到".into())
        }),
    );
    let handle =
        AgentHandle::with_config(root.path().to_owned(), server.config());
    handle.set_autonomous_drain(false);
    let router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "reuse".into(),
            root: project.path().to_owned(),
        })
        .unwrap();
    let dispatch = |name: &str, worker: Option<String>| {
        handle
            .inner
            .dispatch_work_from_router(
                &router,
                DispatchWorkRequest {
                    brief: format!("更新并交付 {name}"),
                    expected_files: vec![name.into()],
                    request_id: Some(format!("dispatch-{name}")),
                    requested_mode: Some(WorkAccessMode::ReadWrite),
                    target_work_id: worker,
                    explicit_dispatch_turn_scope: Some(TurnScope::project(
                        Some("reuse".into()),
                        project.path().to_owned(),
                    )),
                    ..Default::default()
                },
            )
            .unwrap()
    };
    let worker = dispatch("A.txt", None).work_id;
    handle
        .revise_work(
            &router,
            &worker,
            "只读 A.txt，另存并只交付 B.txt",
            "redirect",
        )
        .unwrap();
    handle.cancel_work(&router, &worker).unwrap();
    let third = dispatch("C.txt", Some(worker.clone()));
    assert_eq!(third.work_id, worker);
    let c = project.path().join("C.txt");
    std::fs::write(&c, "original C").unwrap();
    handle
        .inner
        .state
        .rollback_reserve_override_bytes
        .store(1, Ordering::Release);
    let run = handle.run_accepted_once().unwrap().unwrap();
    assert_eq!(run.receipt_id, third.receipt_id);
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.session_pending_cards(&worker).is_empty()
                && !handle.has_active_claim()
                && !handle.session_status(&worker).is_busy()
        },
        "V3 C requires an independent overwrite approval",
    );
    let PendingCard::ScopeConfirm {
        card_id, ticket_id, ..
    } = handle.session_pending_cards(&worker).remove(0)
    else {
        panic!("expected confirmation for C")
    };
    assert_eq!(std::fs::read(&c).unwrap(), b"original C");
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: worker.clone(),
            card_id,
            selection: CardSelection::ApproveScope { ticket_id },
        })
        .unwrap();
    wait_idle(&handle, &worker, "approved C resumed");
    assert_eq!(std::fs::read(&c).unwrap(), b"approved C");
    assert!(!flowy_core::fs::exists(project.path().join("A.txt")).unwrap());
    assert!(!flowy_core::fs::exists(project.path().join("B.txt")).unwrap());
}

#[test]
fn retarget_home_and_project_reject_old_writes_and_settle_only_b() {
    const FIRST: &str = "更新并交付 A.txt";
    const NEXT: &str = "只读 A.txt，禁止再写 A.txt，另存并只交付 B.txt";
    const STAGE_ONLY: &str =
        "只读 A.txt，只允许写入 stage/B.txt，只交付 out/B.txt";
    for (project, wrong_only, brief) in [
        (false, false, NEXT),
        (true, false, NEXT),
        (true, true, NEXT),
        (true, false, STAGE_ONLY),
    ] {
        let root = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let stage_only = brief == STAGE_ONLY;
        if stage_only {
            std::fs::create_dir(workspace.path().join("stage")).unwrap();
        }
        let step = AtomicUsize::new(0);
        let server = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(move |req, _| {
                if is_router_req(req) {
                    return if req.last_tool_result.is_none()
                        && req.last_user == FIRST
                    {
                        MockReply::ToolCalls(vec![(
                            "first".into(),
                            "dispatch_work".into(),
                            json!({"brief": FIRST, "expected_files": ["A.txt"], "mode":"read_write", "request_id":"first"}),
                        )])
                    } else {
                        MockReply::Text("收到".into())
                    };
                }
                if req.last_tool_result.is_none() {
                    step.store(0, Ordering::SeqCst);
                }
                let n = step.fetch_add(1, Ordering::SeqCst);
                let revised = req.last_user.contains("只读");
                let name = if !revised {
                    "A.txt"
                } else if stage_only {
                    "stage/B.txt"
                } else {
                    "B.txt"
                };
                let write = |name: &str, value: &str| {
                    let path = Path::new(req.turn_output_dir().unwrap_or("."))
                        .join(name);
                    MockReply::ToolCalls(vec![(
                        format!("write-{revised}-{n}"),
                        "write_file".into(),
                        json!({"path":path, "content":value}),
                    )])
                };
                if revised && n == 0 {
                    return write("A.txt", "wrong");
                }
                if revised && wrong_only {
                    return MockReply::Text("完成".into());
                }
                if n == usize::from(revised) {
                    return write(
                        name,
                        if revised { "new" } else { "original" },
                    );
                }
                if !project && n == usize::from(revised) + 1 {
                    return MockReply::ToolCalls(vec![(
                        format!("publish-{revised}"),
                        "publish_file".into(),
                        json!({"path":name,"delivery_key":name,"display_name":name}),
                    )]);
                }
                MockReply::Text("本轮完成".into())
            }),
        );
        let handle =
            AgentHandle::with_config(root.path().to_owned(), server.config());
        handle.set_autonomous_drain(true);
        let router = if project {
            handle
                .create_router_project_session(AgentWorkspace {
                    project_id: "retarget".into(),
                    root: workspace.path().to_owned(),
                })
                .unwrap()
        } else {
            handle.create_router_session().unwrap()
        };
        handle.submit_router_message(&router, 80701, FIRST).unwrap();
        del01_wait_for_result(&handle, &router, 1);
        let worker = handle.child_works(&router)[0].work_id.clone();
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let original = engine.session(&worker).unwrap().submission_outcomes;
        let revised = handle
            .revise_work(&router, &worker, brief, "retarget")
            .unwrap();
        del01_wait_for_result(&handle, &router, 2);
        let session = engine.session(&worker).unwrap();
        let receipt = handle.receipt_by_id(&revised.receipt_id).unwrap();
        let submission = receipt.submission_id.unwrap();
        if wrong_only || stage_only {
            assert_ne!(
                session.submission_outcomes[&submission],
                SubmissionOutcome::Completed
            );
            assert!(
                !flowy_core::fs::exists(workspace.path().join("B.txt"))
                    .unwrap()
            );
            if stage_only {
                assert_eq!(
                    std::fs::read_to_string(
                        workspace.path().join("stage/B.txt")
                    )
                    .unwrap(),
                    "new"
                );
                assert!(
                    !flowy_core::fs::exists(workspace.path().join("out/B.txt"))
                        .unwrap()
                );
            }
        } else {
            assert_eq!(
                session.submission_outcomes[&submission],
                SubmissionOutcome::Completed,
                "project={project}"
            );
        }
        for (id, result) in original {
            assert_eq!(session.submission_outcomes[&id], result);
        }
        assert!(session.messages.iter().flat_map(|m| &m.content).any(|block|
            matches!(block,ContentBlock::ToolResult{tool_call_id, is_error: Some(true), ..} if tool_call_id == "write-true-0")));
        assert_eq!(
            session.work_contract.unwrap().required_items,
            receipt.expected_deliverables
        );
        if project {
            assert_eq!(
                std::fs::read_to_string(workspace.path().join("A.txt"))
                    .unwrap(),
                "original"
            );
            if !wrong_only && !stage_only {
                assert_eq!(
                    std::fs::read_to_string(workspace.path().join("B.txt"))
                        .unwrap(),
                    "new"
                );
                let before = handle.artifacts().unwrap().len();
                drop(handle);
                std::fs::write(workspace.path().join("A.txt"), "user changes")
                    .unwrap();
                let reopened = AgentHandle::with_config(
                    root.path().to_owned(),
                    server.config(),
                );
                assert_eq!(reopened.artifacts().unwrap().len(), before);
            }
        } else {
            let commit = session
                .delivery_commits
                .iter()
                .find(|commit| commit.submission_id == submission)
                .unwrap();
            assert_eq!(commit.artifact_ids.len(), 1);
        }
    }
}

fn del01_settled_worker(
    handle: &AgentHandle,
    router: &str,
    revision: u32,
) -> WorkStatus {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    del01_wait_for_result(handle, router, revision);
    let children = handle.child_works(router);
    assert_eq!(children.len(), 1);
    let child = &children[0];
    let worker = &child.work_id;
    let status = handle.session_work_status(worker).unwrap();
    let sub = status.submission_id.as_deref().unwrap();
    let record = engine.session(worker).unwrap();
    assert_eq!(record.status, TurnState::Completed);
    assert_eq!(record.submission_revisions[sub], revision);
    assert_eq!(status.contract_revision, Some(revision));
    assert_eq!(
        status
            .required_items
            .iter()
            .map(flowy_agent_core::RequiredDeliverable::label)
            .collect::<Vec<_>>(),
        ["a.pdf", "b.pdf"]
    );
    assert_eq!(
        status.outcome.as_ref(),
        Some(&record.submission_outcomes[sub])
    );

    let commit = record
        .delivery_commits
        .iter()
        .find(|c| c.submission_id == sub)
        .unwrap();
    assert!(commit.completed_successfully);
    assert_eq!(commit.artifact_ids, status.delivered_artifact_ids);
    let store = handle.artifact_store().unwrap();
    let verified = super::work_events::verify_submission_deliverables(
        &record,
        Some(&store),
        Some(sub),
        None,
        false,
        true,
    );
    assert_eq!(verified.corrupt_or_unreadable_ids, Vec::<String>::new());
    assert_eq!(verified.matched_artifact_ids, commit.artifact_ids);
    assert_eq!(verified.missing_items, status.missing_items);
    assert_eq!(child.delivered_artifact_ids, commit.artifact_ids);
    assert_eq!(child.missing_items, status.missing_items);
    assert_eq!(
        child.state,
        if status.missing_items.is_empty() {
            ChildWorkState::Delivered
        } else {
            ChildWorkState::Partial
        }
    );
    let receipt = handle.receipt_by_id(&status.work_id).unwrap();
    let (sessions, works) =
        handle.board_work_contracts(&[(receipt, ReceiptState::Completed)]);
    assert_eq!(sessions[worker], status);
    assert_eq!(works[&status.work_id], status);
    status
}

#[test]
fn del01_worker_duplicate_publish_revise_late_result_and_reopen() {
    let root = temp_dir("del01-revision");
    let gate = PromptGate::new();
    let server = del01_delivery_server(Arc::clone(&gate));
    // Home Workers publish from a private outputs/<submission> inside the temporary workspace.
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router, 67001, "first-copy")
        .unwrap();
    let first = del01_settled_worker(&handle, &router, 1);
    let worker = first.session_id.as_deref().unwrap();
    assert_eq!(first.delivered_artifact_ids.len(), 1);
    assert_eq!(first.missing_items.len(), 1);
    assert_eq!(
        first.outcome,
        Some(SubmissionOutcome::Partial {
            missing: first.missing_items.clone()
        })
    );
    let record = lock(&handle.inner.engine)
        .as_ref()
        .unwrap()
        .session(worker)
        .unwrap();
    let reports: Vec<_> = record
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter_map(|block| match block {
            ContentBlock::ToolResult {
                artifact: Some(receipt),
                ..
            } => Some(receipt),
            _ => None,
        })
        .collect();
    assert_eq!(reports.len(), 2);
    assert_ne!(reports[0].tool_call_id, reports[1].tool_call_id);
    for report in &reports {
        assert_eq!(report.artifact_id, first.delivered_artifact_ids[0]);
        assert_eq!(
            (report.display_name.as_str(), report.delivery_key.as_str()),
            ("b.pdf", "a")
        );
    }

    let second = handle
        .revise_work(&router, worker, "both-copies", "req-both")
        .unwrap();
    let filled = del01_settled_worker(&handle, &router, 2);
    assert_eq!(filled.work_id, second.receipt_id);
    assert_eq!(filled.delivered_artifact_ids.len(), 2);
    assert!(
        !filled
            .delivered_artifact_ids
            .contains(&first.delivered_artifact_ids[0])
    );
    assert_eq!(filled.outcome, Some(SubmissionOutcome::Completed));
    assert_eq!(filled.missing_items, Vec::<String>::new());
    let retry = handle
        .revise_work(&router, worker, "both-copies", "req-both")
        .unwrap();
    assert!(retry.deduplicated);
    assert_eq!(retry.receipt_id, second.receipt_id);

    handle
        .revise_work(&router, worker, "new-copy", "req-new")
        .unwrap();
    let latest = del01_settled_worker(&handle, &router, 3);
    assert_eq!(latest.delivered_artifact_ids.len(), 1);
    assert_eq!(latest.missing_items, ["a.pdf"]);
    assert_eq!(
        latest.outcome,
        Some(SubmissionOutcome::Partial {
            missing: vec!["a.pdf".into()]
        })
    );
    handle.inject_work_event_for_test(
        &router,
        worker,
        filled.submission_id.clone(),
        Some(2),
    );
    gate.wait_for_key("late-v2", Duration::from_secs(10));
    wait_idle(&handle, &router, "stale result announcement");
    assert_eq!(del01_settled_worker(&handle, &router, 3), latest);

    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    assert_eq!(del01_settled_worker(&reopened, &router, 3), latest);
    let restored = lock(&reopened.inner.engine)
        .as_ref()
        .unwrap()
        .session(worker)
        .unwrap();
    for status in [&first, &filled, &latest] {
        let sub = status.submission_id.as_deref().unwrap();
        assert_eq!(
            restored.submission_outcomes.get(sub),
            status.outcome.as_ref()
        );
    }
}

#[test]
fn del01_worker_short_key_survives_host_verification() {
    let root = temp_dir("del01-key");
    let server = del01_delivery_server(PromptGate::new());
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router, 67002, "short-key")
        .unwrap();
    let status = del01_settled_worker(&handle, &router, 1);
    assert_eq!(status.delivered_artifact_ids.len(), 1);
    let receipt = handle
        .artifact(&status.delivered_artifact_ids[0])
        .unwrap()
        .unwrap()
        .manifest
        .receipt;
    assert_eq!(receipt.display_name, "renamed.pdf");
    assert_eq!(receipt.delivery_key, "a");
    assert_eq!(status.missing_items, ["b.pdf"]);
    assert_eq!(
        status.outcome,
        Some(SubmissionOutcome::Partial {
            missing: vec!["b.pdf".into()]
        })
    );
}

#[test]
fn del01_reused_tool_id_does_not_import_an_older_commit() {
    let root = temp_dir("del01-call");
    let server = del01_delivery_server(PromptGate::new());
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router, 67003, "new-copy")
        .unwrap();
    let first = del01_settled_worker(&handle, &router, 1);
    assert_eq!(first.missing_items, ["a.pdf"]);
    let worker = first.session_id.as_deref().unwrap();
    handle
        .revise_work(&router, worker, "reused-call", "req-reuse")
        .unwrap();
    del01_wait_for_result(&handle, &router, 2);
    let second = handle.session_work_status(worker).unwrap();
    let receipt = |status: &WorkStatus| {
        assert_eq!(status.delivered_artifact_ids.len(), 1);
        handle
            .artifact(&status.delivered_artifact_ids[0])
            .unwrap()
            .unwrap()
            .manifest
            .receipt
    };
    let old = receipt(&first);
    let new = receipt(&second);
    assert_eq!(old.tool_call_id, new.tool_call_id);
    assert_ne!(old.submission_id, new.submission_id);
    assert_ne!(old.artifact_id, new.artifact_id);
    assert_eq!(new.display_name, "a.pdf");
    assert_eq!(second.missing_items, ["b.pdf"]);
    let record = lock(&handle.inner.engine)
        .as_ref()
        .unwrap()
        .session(worker)
        .unwrap();
    let verified = super::work_events::verify_submission_deliverables(
        &record,
        Some(&handle.artifact_store().unwrap()),
        Some(&new.submission_id),
        None,
        false,
        true,
    );
    assert_eq!(verified.matched_artifact_ids, [new.artifact_id]);
    assert_eq!(verified.missing_items, ["b.pdf"]);
    let router_record = lock(&handle.inner.engine)
        .as_ref()
        .unwrap()
        .session(&router)
        .unwrap();
    let result = router_record
        .question_results
        .iter()
        .find(|r| r.submission_id.as_ref() == Some(&new.submission_id))
        .unwrap();
    assert_eq!(result.artifact_ids, second.delivered_artifact_ids);
    assert_eq!(result.missing_items, second.missing_items);
}

#[test]
fn del01_old_work_id_does_not_borrow_new_revision_artifacts() {
    let root = temp_dir("del01-old-work");
    let server = del01_delivery_server(PromptGate::new());
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router, 67004, "new-copy")
        .unwrap();
    let first = del01_settled_worker(&handle, &router, 1);
    let worker = first.session_id.as_deref().unwrap();
    handle
        .revise_work(&router, worker, "only-a", "req-a")
        .unwrap();
    let second = del01_settled_worker(&handle, &router, 2);
    assert_eq!(first.missing_items, ["a.pdf"]);
    assert_eq!(second.missing_items, ["b.pdf"]);
    assert_ne!(first.delivered_artifact_ids, second.delivered_artifact_ids);
    let receipt = handle.receipt_by_id(&first.work_id).unwrap();
    let (_, by_work) =
        handle.board_work_contracts(&[(receipt, ReceiptState::Completed)]);
    for old in [
        handle.work_status(&first.work_id).unwrap(),
        handle
            .work_status(first.submission_id.as_deref().unwrap())
            .unwrap(),
        by_work[&first.work_id].clone(),
    ] {
        assert_eq!(old.delivered_artifact_ids, first.delivered_artifact_ids);
        assert_eq!(old.outcome, first.outcome);
        assert_eq!(old.missing_items, first.missing_items);
    }
}
