//! Black-box public-API integration tests extracted from `handle/router_tests.rs`.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent::{
    AcceptanceQueue, AgentHandle, ChatLine, ChildWorkState, TurnStatus,
};
use serde_json::{Value, json};

#[test]
fn router_announcement_failure_restores_prior_status_without_error_banner() {
    let root = temp_dir("announce-failure-isolation");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "run-ok-then-bad-announce"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "bg-task", "request_id": "req-iso"}),
                        ),
                        (
                            "c-2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "bg-task-2", "request_id": "req-iso-2"}),
                        ),
                    ]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    g.record_arrival("announce-failed");
                    return MockReply::Error(
                        "transient upstream timeout".into(),
                    );
                }
                return MockReply::Text("任务已受理".into());
            }
            MockReply::Text("worker done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 10020, "run-ok-then-bad-announce")
        .unwrap();
    gate.wait_for_key("announce-failed", Duration::from_secs(5));
    wait_idle(&handle, &router_id, "failed announcement settled");

    assert!(
        !matches!(handle.turn_status(), TurnStatus::Error { .. }),
        "background [WorkEventBatch] failure must not flip healthy session to Error: {:?}",
        handle.turn_status()
    );
    let lines = handle.session_lines(&router_id);
    assert!(
        !lines.iter().any(|l| matches!(
            l,
            ChatLine::Status { text } if text == "chat.status_error"
        )),
        "failed background announcement must not append chat.status_error: {lines:?}"
    );
}

#[test]
fn router_announcement_failure_requeues_batch_and_retries() {
    use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    let root = temp_dir("announce-retry");
    let gate = PromptGate::new();
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_c = Arc::clone(&attempts);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "run-then-retry-announce"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-1".into(),
                            "dispatch_work".into(),
                            json!({"brief": "bg-task", "request_id": "req-retry"}),
                        ),
                        (
                            "c-2".into(),
                            "dispatch_work".into(),
                            json!({"brief": "bg-task-2", "request_id": "req-retry-2"}),
                        ),
                    ]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if attempts_c.fetch_add(1, AtomicOrdering::SeqCst) == 0 {
                        return MockReply::Error(
                            "transient upstream timeout".into(),
                        );
                    }
                    return MockReply::Text("retried-announcement".into());
                }
                return MockReply::Text("任务已受理".into());
            }
            MockReply::Text("worker done".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 10031, "run-then-retry-announce")
        .unwrap();

    let lines = wait_for_router_line(
        &handle,
        &router_id,
        "failed announcement must be retried with the same batch",
        |l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("retried-announcement")),
    );
    assert_eq!(attempts.load(AtomicOrdering::SeqCst), 2, "{lines:?}");
    assert!(
        !lines.iter().any(|l| matches!(
            l,
            ChatLine::Status { text } if text == "chat.status_error"
        )),
        "a retried announcement must not leave an error banner: {lines:?}"
    );
}

#[test]
fn router_announcement_retries_exhausted_post_worker_result_directly() {
    let root = temp_dir("announce-fallback");
    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "run-then-always-fail-announce"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({"brief": "bg-task", "request_id": "req-fallback"}),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    return MockReply::Error(
                        "transient upstream timeout".into(),
                    );
                }
                return MockReply::Text("任务已受理".into());
            }
            MockReply::Text("worker-final-report".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(
            &router_id,
            10032,
            "run-then-always-fail-announce",
        )
        .unwrap();

    wait_for_router_line(
        &handle,
        &router_id,
        "exhausted announcements must post the Worker result without a model turn",
        |l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("worker-final-report")),
    );
}

#[test]
fn stage5_empty_announcement_keeps_authoritative_result_with_prior_ack() {
    let root = temp_dir("empty-announcement");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, gate| {
            if !is_router_req(req) {
                if req.last_user.contains("定位证据-2") {
                    return MockReply::Text(
                        "辅助核对 M-8812。来源：https://example.test/m2".into(),
                    );
                }
                return MockReply::Text(
                    "唯一核对结论 N-3721。来源：https://example.test/evidence"
                        .into(),
                );
            }
            if req.last_user.starts_with("[WorkEventBatch]") {
                gate.record_arrival("empty-announcement");
                return MockReply::Text(String::new());
            }
            if req.last_tool_result.is_none() {
                return MockReply::TextThenToolCalls(
                    "收到，我查一下。".into(),
                    vec![
                        (
                            "one-dispatch".into(),
                            "dispatch_work".into(),
                            json!({"brief": "定位证据", "mode": "read_only", "request_id": "req-empty-1"}),
                        ),
                        (
                            "two-dispatch".into(),
                            "dispatch_work".into(),
                            json!({"brief": "定位证据-2", "mode": "read_only", "request_id": "req-empty-2"}),
                        ),
                    ],
                );
            }
            MockReply::Text(String::new())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router, 31901, "查一条结果")
        .unwrap();
    gate.wait_for_key("empty-announcement", Duration::from_secs(5));
    wait_until(
        Duration::from_secs(5),
        || {
            handle.session_lines(&router).iter().any(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text.contains("N-3721"))
        }) && handle.session_lines(&router).iter().any(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text.contains("M-8812"))
        })
        },
        "empty announcement preserves saved Worker results",
    );
    let lines = handle.session_lines(&router);
    assert_eq!(
        lines
            .iter()
            .filter(|line| matches!(line,
        ChatLine::Assistant { text, .. } if text.contains("N-3721")))
            .count(),
        1
    );
    let history = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let records = &history.get(&router).unwrap().question_results;
    assert_eq!(records.len(), 2);
    assert!(records.iter().all(|r| r.delivered_to_chat));
    assert!(records.iter().all(|r| !r.delivered_via_router_message));
}

#[test]
fn s2_t0_repro_committed_result_invisible_while_announcement_pending() {
    let root = temp_dir("s2-t0-repro-pending-announce");
    let gate = PromptGate::new();
    let announce_calls = Arc::new(AtomicUsize::new(0));
    let ac = Arc::clone(&announce_calls);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "查一下最新汇率"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t0-fx".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "fx-query-t0",
                            "mode": "read_only",
                            "request_id": "req-t0-fx"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    ac.fetch_add(1, Ordering::SeqCst);
                    g.record_arrival("t0-announce-started");
                    g.enter_and_wait("t0-announce-hold");
                    return MockReply::Text(
                        "美元兑人民币最新中间价为 7.1850。".into(),
                    );
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("fx-query-t0") {
                return MockReply::Text(
                    "美元兑人民币最新中间价为 7.1850（来源：https://fx.example.com/daily 截至：2026-11-30 15:00）"
                        .into(),
                );
            }
            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();

    handle
        .submit_router_message(&router_id, 62001, "查一下最新汇率")
        .unwrap();

    // Wait until Worker A finished and committed its QuestionResultRecord on disk,
    // while the optional WorkEventBatch announcement (if scheduled) is still pending/held!
    wait_until(
        Duration::from_secs(6),
        || {
            flowy_agent_core::SessionIndex::load(&root)
                .ok()
                .and_then(|idx| idx.get(&router_id).cloned())
                .is_some_and(|rec| {
                    rec.question_results
                        .iter()
                        .any(|r| r.body.contains("7.1850"))
                })
        },
        "Worker A QuestionResultRecord committed",
    );

    // Give inbox flush a brief beat so if an announcement turn was triggered, it hits the gate.
    std::thread::sleep(Duration::from_millis(80));
    let visible_before_announce = handle
        .session_lines(&router_id)
        .iter()
        .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("7.1850")));
    let chat_visible_before_announce = handle
        .chat_history()
        .rows
        .iter()
        .any(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("7.1850")));
    let announces = announce_calls.load(Ordering::SeqCst);

    gate.release("t0-announce-hold");
    wait_idle(&handle, &router_id, "repro teardown");

    assert!(
        visible_before_announce && chat_visible_before_announce,
        "S2-T0 REPRO: committed QuestionResultRecord ('7.1850') stayed invisible in Router chat while WorkEventBatch announcement was pending/hung (visible_session={visible_before_announce}, visible_chat={chat_visible_before_announce}, announce_calls={announces})"
    );
}

#[test]
fn s2_t0_repro_news_brief_followups_scratch_and_tool_failures() {
    let root = temp_dir("s2-t0-news-brief-repro");
    let gate = PromptGate::new();
    let w1_calls = Arc::new(AtomicUsize::new(0));
    let w1_calls_srv = Arc::clone(&w1_calls);
    let announce_error = Arc::new(Mutex::new(None::<String>));
    let ownership_error = Arc::new(Mutex::new(None::<String>));
    let ownership_error_srv = Arc::clone(&ownership_error);
    let shared_scratch_art_id = Arc::new(Mutex::new(None::<String>));
    let shared_art_srv = Arc::clone(&shared_scratch_art_id);
    let followup2_step = Arc::new(AtomicUsize::new(0));
    let followup2_step_srv = Arc::clone(&followup2_step);
    let w2_unbound_glob_ran = Arc::new(AtomicBool::new(false));
    let w2_glob_srv = Arc::clone(&w2_unbound_glob_ran);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            if is_router_req(req) {
                if req.last_user == "检索今天要闻并整理简报"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t0-news-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "news-brief-search",
                            "mode": "read_write",
                            "request_id": "req-t0-news-1"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("unbound-empty-dir-scan") {
                        return MockReply::Text(
                            "空目录中未找到简报文件。".into(),
                        );
                    }
                    return MockReply::Text("后台步骤已记录。".into());
                }
                if req.last_user == "现在进展怎么样了？" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-t0-status".into(),
                            "query_work_status".into(),
                            json!({}),
                        )]);
                    }
                    return MockReply::Text(
                        "当前已写入临时记录 _scratch_note.txt。".into(),
                    );
                }
                if req.last_user == "把刚才简报全文贴出来" {
                    let step =
                        followup2_step_srv.fetch_add(1, Ordering::SeqCst);
                    if step == 0 && req.last_tool_result.is_none() {
                        let fake_target = shared_art_srv
                            .lock()
                            .unwrap()
                            .clone()
                            .unwrap_or_else(|| "art-missing".into());
                        return MockReply::ToolCalls(vec![(
                            "c-t0-bad-target".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "read-brief",
                                "mode": "read_write",
                                "target_object_ids": [fake_target],
                                "request_id": "req-t0-bad-obj"
                            }),
                        )]);
                    }
                    if step == 1 {
                        *ownership_error_srv.lock().unwrap() =
                            req.last_tool_result.clone();
                        return MockReply::ToolCalls(vec![(
                            "c-t0-unbound-ro".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "unbound-empty-dir-scan",
                                "mode": "read_only",
                                "request_id": "req-t0-ro-scan"
                            }),
                        )]);
                    }
                    return MockReply::Text(
                        "只读扫描为空，未找到可贴出的正文。".into(),
                    );
                }
                return MockReply::Text(String::new());
            }

            if req.last_user.contains("news-brief-search") {
                let idx = w1_calls_srv.fetch_add(1, Ordering::SeqCst);
                if idx == 0 {
                    return MockReply::ToolCalls(vec![(
                        "w1-write".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("_scratch_note.txt"),
                            "content": "todo: retry"
                        }),
                    )]);
                }
                if idx == 1 {
                    return MockReply::ToolCalls(vec![(
                        "w1-pub".into(),
                        "publish_file".into(),
                        json!({
                            "path": "_scratch_note.txt",
                            "delivery_key": "k-t0-scratch",
                            "display_name": "_scratch_note.txt"
                        }),
                    )]);
                }
                // Advance committed_wal_seq periodically so the live zero-WAL-commit
                // stall watchdog does not trip before exercising the 24-turn
                // MAX_TOOL_TURNS_REACHED cap.
                if idx == 9 || idx == 18 {
                    return MockReply::ToolCalls(vec![(
                        format!("w1-progress-{idx}"),
                        "write_file".into(),
                        json!({
                            "path": worker_out(&format!("_scratch_progress_{idx}.txt")),
                            "content": format!("step-{idx}")
                        }),
                    )]);
                }
                // Distinct patterns exercise the 24-turn MAX_TOOL_TURNS_REACHED cap rather than the identical-args CycleGuard.
                return MockReply::ToolCalls(vec![(
                    format!("w1-glob-{idx}"),
                    "glob".into(),
                    json!({ "pattern": format!("*_turn{idx}.md") }),
                )]);
            }

            if req.last_user.contains("unbound-empty-dir-scan") {
                if req.last_tool_result.is_none() {
                    w2_glob_srv.store(true, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "w2-glob".into(),
                        "glob".into(),
                        json!({ "pattern": "*" }),
                    )]);
                }
                return MockReply::Text("目录为空。".into());
            }

            MockReply::Text("worker-ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    // Turn 1: original request (24 assistant calls in W1, 11B _scratch_note.txt, 0 final body,
    // settles deterministically on turn-cap with 0 redundant WorkEventBatch round-trip).
    handle
        .submit_router_message(&router_id, 63001, "检索今天要闻并整理简报")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Failed)
        },
        "Turn 1 W1 settled as failed",
    );

    assert_eq!(w1_calls.load(Ordering::SeqCst), 24);
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].state, ChildWorkState::Failed);
    assert!(
        works[0].delivered_artifact_ids.is_empty(),
        "turn-cap truncation must not promote staged _scratch_note.txt into a committed delivery"
    );
    let ws_root = works[0].workspace_root.clone().expect("W1 workspace root");
    let scratch_disk = [ws_root.clone(), ws_root.join("outputs")]
        .into_iter()
        .flat_map(|dir| std::fs::read_dir(dir).ok().into_iter().flatten())
        .filter_map(Result::ok)
        .flat_map(|entry| {
            let p = entry.path();
            if flowy_core::fs::is_dir(&p) {
                std::fs::read_dir(p)
                    .ok()
                    .into_iter()
                    .flatten()
                    .filter_map(Result::ok)
                    .map(|e| e.path())
                    .collect::<Vec<_>>()
            } else {
                vec![p]
            }
        })
        .find(|p| {
            p.file_name().and_then(|n| n.to_str()) == Some("_scratch_note.txt")
        })
        .expect("11B _scratch_note.txt written in W1 workspace");
    assert_eq!(std::fs::metadata(&scratch_disk).unwrap().len(), 11);
    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let w1_session = idx.get(&works[0].work_id).unwrap();
    assert!(matches!(
        &w1_session.status,
        flowy_agent_core::TurnState::Error { message } if message.contains("MAX_TOOL_TURNS_REACHED")
    ));
    let w1_has_final_body = w1_session.messages.iter().any(|m| {
        m.role == flowy_agent_core::Role::Assistant
            && !m.text().trim().is_empty()
    });
    assert!(!w1_has_final_body, "W1 stopped with 0 final body text");
    assert!(
        announce_error.lock().unwrap().is_none(),
        "single host-closed turn-cap worker must skip redundant WorkEventBatch LLM calls"
    );
    let r_rec = idx.get(&router_id).unwrap();
    assert!(
        r_rec.question_results.iter().any(|r| {
            r.worker_id == works[0].work_id
                && r.is_error
                && r.body == "chat.error_turn_limit_reached"
        }),
        "Turn 1 must persist localized error_turn_limit_reached on host closing"
    );
    *shared_scratch_art_id.lock().unwrap() =
        Some("art-scratch-stale".to_owned());

    // Follow-up 1: progress inquiry
    handle
        .submit_router_message(&router_id, 63002, "现在进展怎么样了？")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::User { text, .. } if text == "现在进展怎么样了？")
                })
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("_scratch_note.txt"))
                })
        },
        "Follow-up 1 progress reply",
    );

    // Follow-up 2: full-text request -> Class 2 OBJECT_OWNERSHIP_DENIED + unbound empty-dir RO glob scan
    handle
        .submit_router_message(&router_id, 63003, "把刚才简报全文贴出来")
        .unwrap();
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && ownership_error.lock().unwrap().is_some()
                && w2_unbound_glob_ran.load(Ordering::SeqCst)
                && handle.child_works(&router_id).len() == 2
        },
        "Follow-up 2 ownership error and unbound RO scan",
    );
    let cls2_err = ownership_error.lock().unwrap().clone().unwrap();
    assert!(
        cls2_err.contains("OBJECT_OWNERSHIP_DENIED"),
        "Class 2 error must capture artifact_id rejected as target_object_ids: {cls2_err}"
    );
}

#[test]
fn s2_t2a_turn_cap_persists_failure_blocks_reclaim_preserves_prior_artifacts_and_unpromoted_scratch()
 {
    let root = temp_dir("s2-t2a-turn-cap-host");
    let gate = PromptGate::new();
    let w2_calls = Arc::new(AtomicUsize::new(0));
    let w2_calls_srv = Arc::clone(&w2_calls);
    let w2_writes = Arc::new(AtomicUsize::new(0));
    let w2_writes_srv = Arc::clone(&w2_writes);
    let success_deliveries = Arc::new(AtomicUsize::new(0));
    let success_deliveries_srv = Arc::clone(&success_deliveries);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };

            if is_router_req(req) {
                if req.last_user == "先产出初版简报"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t2a-v1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t2a-v1-report",
                            "mode": "read_write",
                            "request_id": "req-t2a-v1"
                        }),
                    )]);
                }
                if req.last_user == "再执行多轮检索并写入草稿"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t2a-v2".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "t2a-v2-cap",
                            "mode": "read_write",
                            "request_id": "req-t2a-v2"
                        }),
                    )]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("t2a-v1-report")
                        && !req.last_user.contains("t2a-v2-cap")
                    {
                        success_deliveries_srv.fetch_add(1, Ordering::SeqCst);
                        return MockReply::Text("初版简报已交付。".into());
                    }
                    if req.last_user.contains("\"outcome\":\"completed\"")
                        && req.last_user.contains("t2a-v2-cap")
                    {
                        success_deliveries_srv.fetch_add(1, Ordering::SeqCst);
                    }
                    return MockReply::Text(
                        "本轮在到达步数上限前未完成，请调整范围。".into(),
                    );
                }
                return MockReply::Text(String::new());
            }

            if req.last_user.contains("t2a-v1-report") {
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "t2a-v1-w".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("v1_report.md"),
                            "content": "# 初版简报\n\n已核实正文。"
                        }),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or("")
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "t2a-v1-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "v1_report.md",
                            "delivery_key": "k-t2a-v1",
                            "display_name": "v1_report.md"
                        }),
                    )]);
                }
                return MockReply::Text("初版简报已完成。".into());
            }

            if req.last_user.contains("t2a-v2-cap") {
                let idx = w2_calls_srv.fetch_add(1, Ordering::SeqCst);
                if idx == 0 {
                    w2_writes_srv.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "t2a-v2-w".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("_scratch_note.txt"),
                            "content": "todo: retry"
                        }),
                    )]);
                }
                if idx == 1 {
                    return MockReply::ToolCalls(vec![(
                        "t2a-v2-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "_scratch_note.txt",
                            "delivery_key": "k-t2a-scratch-uncommitted",
                            "display_name": "_scratch_note.txt"
                        }),
                    )]);
                }
                // Advance committed_wal_seq periodically so the live zero-WAL-commit
                // stall watchdog does not trip before exercising the 24-turn
                // MAX_TOOL_TURNS_REACHED cap.
                if idx == 9 || idx == 18 {
                    return MockReply::ToolCalls(vec![(
                        format!("t2a-v2-progress-{idx}"),
                        "write_file".into(),
                        json!({
                            "path": worker_out(&format!("_scratch_progress_{idx}.txt")),
                            "content": format!("step-{idx}")
                        }),
                    )]);
                }
                // Distinct patterns exercise the 24-turn MAX_TOOL_TURNS_REACHED cap rather than the identical-args CycleGuard.
                return MockReply::ToolCalls(vec![(
                    format!("t2a-v2-g-{idx}"),
                    "glob".into(),
                    json!({ "pattern": format!("*_turn{idx}.md") }),
                )]);
            }

            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    // Step 1: commit prior v1_report.md cleanly.
    handle
        .submit_router_message(&router_id, 63101, "先产出初版简报")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 1
                && handle.child_works(&router_id)[0].state
                    == ChildWorkState::Delivered
        },
        "v1 report delivered",
    );
    let v1_art_id = handle.child_works(&router_id)[0]
        .delivered_artifact_ids
        .first()
        .cloned()
        .expect("v1_report.md artifact id");
    let deliveries_before_v2 = success_deliveries.load(Ordering::SeqCst);

    // Step 2: run v2 worker hitting 24-turn cap with scratch write + staged publish_file.
    handle
        .submit_router_message(&router_id, 63102, "再执行多轮检索并写入草稿")
        .unwrap();
    let v2_deadline = std::time::Instant::now()
        + common::effective_wait_timeout(Duration::from_secs(45));
    loop {
        let works_now = handle.child_works(&router_id);
        let ready = !handle.has_busy_session()
            && works_now.len() == 2
            && works_now.iter().any(|w| {
                w.title.contains("t2a-v2-cap")
                    && w.state == ChildWorkState::Failed
            });
        if ready {
            break;
        }
        assert!(
            std::time::Instant::now() < v2_deadline,
            "v2 worker settled as failed at 24-turn cap: busy={}, w2_calls={}, works={:?}, reqs={:?}",
            handle.has_busy_session(),
            w2_calls.load(Ordering::SeqCst),
            works_now,
            server
                .recorded
                .lock()
                .unwrap()
                .iter()
                .map(|r| (
                    r.tool_names.len(),
                    r.last_user.chars().take(60).collect::<String>(),
                    r.last_tool_result
                        .as_ref()
                        .map(|s| s.chars().take(80).collect::<String>())
                ))
                .collect::<Vec<_>>()
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(w2_calls.load(Ordering::SeqCst), 24);
    assert_eq!(w2_writes.load(Ordering::SeqCst), 1);

    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let works = handle.child_works(&router_id);
    let w2_summary = works
        .iter()
        .find(|w| w.title.contains("t2a-v2-cap"))
        .expect("v2 summary");
    assert_eq!(w2_summary.delivered_artifact_ids, Vec::<String>::new());
    let w2_rec = idx.get(&w2_summary.work_id).unwrap();
    assert!(matches!(
        &w2_rec.status,
        flowy_agent_core::TurnState::Error { message }
            if message.contains("MAX_TOOL_TURNS_REACHED")
                && flowy_agent_core::classify_failure(message)
                    == flowy_agent_core::FailureClass::Deterministic
    ));
    assert_eq!(
        w2_rec.delivery_commits,
        Vec::<flowy_agent_core::DeliveryCommit>::new()
    );
    assert!(w2_rec.submission_outcomes.values().any(|out| {
        matches!(
            out,
            flowy_agent_core::SubmissionOutcome::Failed { message }
                if message.contains("MAX_TOOL_TURNS_REACHED")
        )
    }));

    let queue = AcceptanceQueue::new(root.to_path_buf());
    let w2_receipt = queue
        .all()
        .unwrap()
        .into_iter()
        .find(|r| {
            r.target_session_id.as_deref() == Some(w2_summary.work_id.as_str())
        })
        .expect("v2 receipt on disk");
    assert_eq!(w2_receipt.attempts, 1);
    assert!(w2_receipt.dead);
    assert!(!w2_receipt.needs_verification);
    assert_eq!(
        w2_receipt.failure_class,
        Some(flowy_agent_core::FailureClass::Deterministic)
    );
    assert!(
        w2_receipt
            .last_error
            .as_deref()
            .unwrap_or("")
            .contains("MAX_TOOL_TURNS_REACHED")
    );

    // Prior committed artifact remains intact; scratch note was never promoted into ArtifactStore.
    let store =
        flowy_agent::ArtifactStore::open(root.join("artifacts")).unwrap();
    let payload = store.read_payload(&v1_art_id).unwrap();
    assert_eq!(payload, "# 初版简报\n\n已核实正文。".as_bytes());
    let all_items = store.list().unwrap();
    assert!(
        all_items
            .iter()
            .all(|a| a.manifest.receipt.artifact_id == v1_art_id),
        "truncated scratch must never be promoted into committed artifacts: {all_items:?}"
    );

    // Ensure router recorded error result rather than a success delivery notice for v2.
    let router_rec = idx.get(&router_id).unwrap();
    assert!(
        router_rec
            .question_results
            .iter()
            .any(|r| { r.worker_id == w2_summary.work_id && r.is_error }),
        "truncated worker must record is_error=true question result"
    );
    assert_eq!(
        success_deliveries.load(Ordering::SeqCst),
        deliveries_before_v2
    );

    // Step 3: Restart handle & trigger drain -> 0 reclaims, 0 repeated side effects, 0 success deliveries!
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.set_autonomous_drain(true);
    assert!(
        reopened.run_accepted_once().unwrap().is_none(),
        "restarted queue must NOT auto-reclaim deterministic turn-cap failure"
    );
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(w2_calls.load(Ordering::SeqCst), 24);
    assert_eq!(w2_writes.load(Ordering::SeqCst), 1);
    assert_eq!(
        success_deliveries.load(Ordering::SeqCst),
        deliveries_before_v2
    );
    let receipt_after_restart = queue
        .get(&w2_receipt.id)
        .unwrap()
        .expect("receipt survives restart");
    assert_eq!(receipt_after_restart.attempts, 1);
    assert_eq!(
        store.read_payload(&v1_art_id).unwrap(),
        "# 初版简报\n\n已核实正文。".as_bytes()
    );
}

#[test]
fn s2_t2b_state_1_scratch_only_and_pretool_prose_never_claim_delivered_and_skip_summary()
 {
    let root = temp_dir("s2-t2b-state1-scratch");
    let gate = PromptGate::new();
    let batch_calls = Arc::new(AtomicUsize::new(0));
    let bc_srv = Arc::clone(&batch_calls);
    let step = Arc::new(AtomicUsize::new(0));
    let step_srv = Arc::clone(&step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    bc_srv.fetch_add(1, Ordering::SeqCst);
                    return MockReply::Text("unexpected".into());
                }
                if req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "c-s1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "整理一份简报",
                            "expected_files": ["news_brief.md"],
                            "mode": "read_write",
                            "request_id": "req-t2b-s1"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            let n = step_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // Pre-tool narration MUST NOT leak into final QuestionResultRecord.body!
                return MockReply::TextThenToolCalls(
                    "我先去查一下资料并记个草稿。".into(),
                    vec![(
                        "w-s1-write".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("_scratch_note.txt"),
                            "content": "scratch only 11B"
                        }),
                    )],
                );
            }
            if n == 1 {
                return MockReply::ToolCalls(vec![(
                    "w-s1-pub".into(),
                    "publish_file".into(),
                    json!({
                        "path": "_scratch_note.txt",
                        "delivery_key": "k-s1-scratch",
                        "display_name": "_scratch_note.txt"
                    }),
                )]);
            }
            MockReply::Text(String::new())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(&router_id, 65001, "搜下今天新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && !handle.child_works(&router_id).is_empty()
                && handle.child_works(&router_id)[0].state
                    == ChildWorkState::Failed
        },
        "scratch-only worker fails honestly",
    );

    let works = handle.child_works(&router_id);
    assert_eq!(works[0].state, ChildWorkState::Failed);
    assert!(
        works[0].delivered_artifact_ids.is_empty(),
        "scratch file must NEVER count in delivered_artifact_ids: {:?}",
        works[0].delivered_artifact_ids
    );
    assert!(
        works[0]
            .missing_items
            .iter()
            .any(|m| m.contains("news_brief.md")),
        "missing news_brief.md must remain visible: {:?}",
        works[0].missing_items
    );
    assert_eq!(batch_calls.load(Ordering::SeqCst), 0);

    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let r_rec = idx.get(&router_id).unwrap();
    let qr = r_rec
        .question_results
        .iter()
        .find(|r| r.worker_id == works[0].work_id)
        .expect("host closing result committed");
    assert!(qr.is_error);
    assert_eq!(qr.body, "chat.result_missing_deliverable");
    assert_eq!(qr.artifact_ids, Vec::<String>::new());

    let lines = handle.session_lines(&router_id);
    assert!(
        !lines.iter().any(|l| match l {
            ChatLine::Assistant { text, .. } =>
                text.contains("我先去查一下资料"),
            _ => false,
        }),
        "pre-tool prose must not leak as public reply: {lines:?}"
    );
    assert!(lines.iter().any(|l| {
        matches!(l, ChatLine::Status { text } if text == "chat.result_missing_deliverable")
    }));
}

#[test]
fn s2_t2b_state_2_compliant_markdown_binds_from_router_promise_and_delivers_once()
 {
    let root = temp_dir("s2-t2b-state2-compliant");
    let gate = PromptGate::new();
    let batch_calls = Arc::new(AtomicUsize::new(0));
    let bc_srv = Arc::clone(&batch_calls);
    let step = Arc::new(AtomicUsize::new(0));
    let step_srv = Arc::clone(&step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]") {
                    bc_srv.fetch_add(1, Ordering::SeqCst);
                    return MockReply::Text("unexpected".into());
                }
                if req.last_tool_result.is_none() {
                    // Router explicitly promises news_brief.md in prose while brief omits filename!
                    return MockReply::TextThenToolCalls(
                        "好的，我将生成正式文件 news_brief.md。".into(),
                        vec![(
                            "c-s2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "整理今天新闻要点",
                                "mode": "read_write",
                                "request_id": "req-t2b-s2"
                            }),
                        )],
                    );
                }
                return MockReply::Text(String::new());
            }
            let n = step_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockReply::TextThenToolCalls(
                    "正在写作，稍候。".into(),
                    vec![(
                        "w-s2-write".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("news_brief.md"),
                            "content": "# 今日要闻简报\n\n1. AI 芯片新品发布。"
                        }),
                    )],
                );
            }
            if n == 1 {
                return MockReply::ToolCalls(vec![(
                    "w-s2-pub".into(),
                    "publish_file".into(),
                    json!({
                        "path": "news_brief.md",
                        "delivery_key": "k-news-brief",
                        "display_name": "news_brief.md"
                    }),
                )]);
            }
            MockReply::Text(
                "# 今日要闻简报\n\n已整理完毕并生成 news_brief.md。".into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(&router_id, 65002, "帮我整理今天新闻")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && !handle.child_works(&router_id).is_empty()
                && handle.child_works(&router_id)[0].state
                    == ChildWorkState::Delivered
        },
        "compliant markdown delivered cleanly",
    );

    let works = handle.child_works(&router_id);
    assert_eq!(works[0].state, ChildWorkState::Delivered);
    assert_eq!(works[0].missing_items, Vec::<String>::new());
    assert_eq!(works[0].delivered_artifact_ids.len(), 1);
    let art_id = works[0].delivered_artifact_ids[0].clone();
    assert_eq!(batch_calls.load(Ordering::SeqCst), 0);

    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let w_rec = idx.get(&works[0].work_id).unwrap();
    assert!(
        w_rec.work_contract.as_ref().is_some_and(|wc| wc
            .required_items
            .iter()
            .any(|r| r.filename.as_deref() == Some("news_brief.md"))),
        "Router promise must bind news_brief.md to Worker WorkContract: {:?}",
        w_rec.work_contract
    );
    let store =
        flowy_agent::ArtifactStore::open(root.join("artifacts")).unwrap();
    assert_eq!(
        store.read_payload(&art_id).unwrap(),
        "# 今日要闻简报\n\n1. AI 芯片新品发布。".as_bytes()
    );
    let r_rec = idx.get(&router_id).unwrap();
    let qr = r_rec
        .question_results
        .iter()
        .find(|r| r.worker_id == works[0].work_id)
        .expect("committed result");
    assert!(!qr.is_error);
    assert!(qr.body.contains("已整理完毕"));
    assert!(!qr.body.contains("正在写作"));
    assert_eq!(qr.artifact_ids, vec![art_id.clone()]);

    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.select_session(&router_id).unwrap();
    let reopened_lines = reopened.chat_history().rows;
    assert!(reopened_lines.iter().any(|l| {
        matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == &art_id)
    }));
}

#[test]
fn s2_t2b_state_3_missing_corrupt_artifact_and_unmatched_file_partial_library()
{
    let root = temp_dir("s2-t2b-state3-partial-corrupt");
    let gate = PromptGate::new();
    let step_a = Arc::new(AtomicUsize::new(0));
    let step_a_srv = Arc::clone(&step_a);
    let step_b = Arc::new(AtomicUsize::new(0));
    let step_b_srv = Arc::clone(&step_b);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_tool_result.is_none() && req.last_user == "case-a" {
                    return MockReply::ToolCalls(vec![(
                        "c-a".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "task-a-brief",
                            "expected_files": ["news_brief.md"],
                            "mode": "read_write",
                            "request_id": "req-t2b-s3a"
                        }),
                    )]);
                }
                if req.last_tool_result.is_none() && req.last_user == "case-b" {
                    return MockReply::ToolCalls(vec![(
                        "c-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "task-b-brief",
                            "expected_files": ["target.md"],
                            "mode": "read_write",
                            "request_id": "req-t2b-s3b"
                        }),
                    )]);
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("task-a-brief") {
                let n = step_a_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "wa-1".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("extra_notes.md"),
                            "content": "unmatched valid library note"
                        }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "wa-2".into(),
                        "publish_file".into(),
                        json!({
                            "path": "extra_notes.md",
                            "delivery_key": "k-extra",
                            "display_name": "extra_notes.md"
                        }),
                    )]);
                }
                return MockReply::Text("先汇总了部分调研结论。".into());
            }
            let n = step_b_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockReply::ToolCalls(vec![(
                    "wb-1".into(),
                    "write_file".into(),
                    json!({
                        "path": worker_out("target.md"),
                        "content": "to be corrupted"
                    }),
                )]);
            }
            if n == 1 {
                return MockReply::ToolCalls(vec![(
                    "wb-2".into(),
                    "publish_file".into(),
                    json!({
                        "path": "target.md",
                        "delivery_key": "k-target",
                        "display_name": "target.md"
                    }),
                )]);
            }
            MockReply::Text("已生成 target.md。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    // Case A: Unmatched valid file stays in Library WITHOUT claiming news_brief.md delivered!
    handle
        .submit_router_message(&router_id, 65003, "case-a")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .any(|w| w.state == ChildWorkState::Partial)
        },
        "case A settles as partial",
    );
    let wa = handle.child_works(&router_id).into_iter().next().unwrap();
    assert_eq!(wa.state, ChildWorkState::Partial);
    assert!(
        wa.delivered_artifact_ids.is_empty(),
        "unmatched extra_notes.md must not impersonate news_brief.md"
    );
    assert!(wa.missing_items.iter().any(|m| m.contains("news_brief.md")));
    let store =
        flowy_agent::ArtifactStore::open(root.join("artifacts")).unwrap();
    assert_eq!(
        store.list().unwrap().len(),
        1,
        "unmatched valid file preserves Library semantics in ArtifactStore"
    );

    // Case B: Corrupt/delete payload on disk -> state immediately drops from delivered to partial/non-delivered!
    handle
        .submit_router_message(&router_id, 65004, "case-b")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .any(|w| w.state == ChildWorkState::Delivered)
        },
        "case B initial commit",
    );
    let wb = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id != wa.work_id)
        .unwrap();
    let target_aid = wb.delivered_artifact_ids[0].clone();
    let target_rec = store.get(&target_aid).unwrap().unwrap();
    std::fs::write(
        root.join("artifacts")
            .join(&target_rec.manifest.payload_relative_path),
        b"corrupted-digest-bytes",
    )
    .unwrap();
    let wb_after = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == wb.work_id)
        .unwrap();
    assert_ne!(wb_after.state, ChildWorkState::Delivered);
    assert_eq!(wb_after.delivered_artifact_ids, Vec::<String>::new());
    assert!(
        wb_after
            .missing_items
            .iter()
            .any(|m| m.contains("target.md"))
    );
}

#[test]
fn s2_t2b_state_4_plain_search_query_infers_zero_files_and_delivers_text() {
    let root = temp_dir("s2-t2b-state4-plain-text");
    let gate = PromptGate::new();
    let step = Arc::new(AtomicUsize::new(0));
    let step_srv = Arc::clone(&step);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    return MockReply::TextThenToolCalls(
                        "收到，正在为您检索今日要闻。".into(),
                        vec![(
                            "c-s4".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "搜索今天 AI 行业主要新闻并总结要点附来源",
                                "mode": "read_write",
                                "request_id": "req-t2b-s4"
                            }),
                        )],
                    );
                }
                return MockReply::Text(String::new());
            }
            if step_srv.fetch_add(1, Ordering::SeqCst) == 0 {
                return MockReply::TextThenToolCalls(
                    "正在运行搜索。".into(),
                    vec![(
                        "w-s4-glob".into(),
                        "glob".into(),
                        json!({ "pattern": "*.md" }),
                    )],
                );
            }
            MockReply::Text(
                "今日 AI 要闻：\n1. 新推理模型发布。\n来源：https://example.com/news"
                    .into(),
            )
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(
            &router_id,
            65005,
            "帮我搜一下今天 AI 行业新闻，总结要点并给来源",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && !handle.child_works(&router_id).is_empty()
                && handle.child_works(&router_id)[0].state
                    == ChildWorkState::Completed
        },
        "plain search completes cleanly",
    );

    let works = handle.child_works(&router_id);
    assert_eq!(works[0].state, ChildWorkState::Completed);
    assert_eq!(works[0].missing_items, Vec::<String>::new());
    assert_eq!(works[0].delivered_artifact_ids, Vec::<String>::new());

    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let w_rec = idx.get(&works[0].work_id).unwrap();
    assert!(
        w_rec
            .work_contract
            .as_ref()
            .is_none_or(|wc| wc.required_items.is_empty()),
        "plain search query must not infer spurious file deliverables: {:?}",
        w_rec.work_contract
    );
    let r_rec = idx.get(&router_id).unwrap();
    let qr = r_rec
        .question_results
        .iter()
        .find(|r| r.worker_id == works[0].work_id)
        .unwrap();
    assert!(!qr.is_error);
    assert!(qr.body.contains("今日 AI 要闻"));
    assert!(!qr.body.contains("正在运行搜索"));
    assert_eq!(qr.sources, vec!["https://example.com/news".to_owned()]);
}

#[test]
fn s2_t2b_state_5_stale_report_rejected_wrong_tool_batch_discarded_and_long_summary_fold()
 {
    let root = temp_dir("s2-t2b-state5-stale-batch");
    let gate = PromptGate::new();
    let v1_step = Arc::new(AtomicUsize::new(0));
    let v1_step_srv = Arc::clone(&v1_step);
    let wrong_tool_err = Arc::new(Mutex::new(None::<String>));
    let wrong_err_srv = Arc::clone(&wrong_tool_err);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user == "turn-v1" && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-v1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "create v1 report",
                            "expected_files": ["v1_report.md"],
                            "mode": "read_write",
                            "request_id": "req-t2b-v1"
                        }),
                    )]);
                }
                if req.last_user == "multi-wrong-tool"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-m1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "mw-a",
                                "mode": "read_only",
                                "request_id": "req-mw-a"
                            }),
                        ),
                        (
                            "c-m2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "mw-b",
                                "mode": "read_only",
                                "request_id": "req-mw-b"
                            }),
                        ),
                    ]);
                }
                if req.last_user == "multi-long-synth"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![
                        (
                            "c-ls1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "ls-a",
                                "mode": "read_only",
                                "request_id": "req-ls-a"
                            }),
                        ),
                        (
                            "c-ls2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "ls-b",
                                "mode": "read_only",
                                "request_id": "req-ls-b"
                            }),
                        ),
                    ]);
                }
                if req.last_user.starts_with("[WorkEventBatch]") {
                    if req.last_user.contains("部分 A 结论")
                        || req.last_user.contains("部分 B 结论")
                    {
                        if req.last_tool_result.is_none() {
                            return MockReply::ToolCalls(vec![(
                                "bad-batch-disp".into(),
                                "dispatch_work".into(),
                                json!({
                                    "brief": "forbidden",
                                    "mode": "read_only",
                                    "request_id": "req-bad-disp"
                                }),
                            )]);
                        }
                        *wrong_err_srv.lock().unwrap() =
                            req.last_tool_result.clone();
                        return MockReply::Text(
                            "这是禁止工具调用后的替代总结。".into(),
                        );
                    }
                    if req.last_user.contains("短结论A")
                        || req.last_user.contains("短结论B")
                    {
                        return MockReply::Text(
                            "# 综合简报总结\n\n- 基于两路调研合并整理的更详尽说明，保留原要点结构并补充汇总结论。"
                                .into(),
                        );
                    }
                    return MockReply::Text(String::new());
                }
                return MockReply::Text(String::new());
            }

            if req.last_user.contains("create v1 report") {
                let n = v1_step_srv.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    return MockReply::ToolCalls(vec![(
                        "wv1-w".into(),
                        "write_file".into(),
                        json!({
                            "path": worker_out("v1_report.md"),
                            "content": "old v1 report"
                        }),
                    )]);
                }
                if n == 1 {
                    return MockReply::ToolCalls(vec![(
                        "wv1-p".into(),
                        "publish_file".into(),
                        json!({
                            "path": "v1_report.md",
                            "delivery_key": "k-v1",
                            "display_name": "v1_report.md"
                        }),
                    )]);
                }
                return MockReply::Text("v1 已完成。".into());
            }
            if req.last_user.contains("请改写成新版") {
                // v2 revision stops with no final text & no new file -> MUST NOT reuse v1_report.md!
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("mw-a") {
                return MockReply::Text("部分 A 结论".into());
            }
            if req.last_user.contains("mw-b") {
                return MockReply::Text("部分 B 结论".into());
            }
            if req.last_user.contains("ls-a") {
                return MockReply::Text("短结论A".into());
            }
            if req.last_user.contains("ls-b") {
                return MockReply::Text("短结论B".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    // Part A: Stale v1 report cannot impersonate v2 delivery
    handle
        .submit_router_message(&router_id, 65006, "turn-v1")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "v1 delivered",
    );
    let w_id = handle.child_works(&router_id)[0].work_id.clone();
    handle
        .revise_work(
            &router_id,
            &w_id,
            "请改写成新版并输出 v2_report.md",
            "req-rev-v2",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .iter()
                    .find(|w| w.work_id == w_id)
                    .is_some_and(|w| {
                        w.state == ChildWorkState::Failed
                            && w.contract_revision == Some(2)
                    })
        },
        "v2 settles as failed without reusing v1 report",
    );
    let w_v2 = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id == w_id)
        .unwrap();
    assert_eq!(w_v2.state, ChildWorkState::Failed);
    assert_eq!(w_v2.delivered_artifact_ids, Vec::<String>::new());

    // Part B1: Wrong tool (`dispatch_work`) during WorkEventBatch discards replacement prose
    handle
        .submit_router_message(&router_id, 65007, "multi-wrong-tool")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && wrong_tool_err.lock().unwrap().is_some()
        },
        "wrong-tool WorkEventBatch reconciled",
    );
    let cls1 = wrong_tool_err.lock().unwrap().clone().unwrap();
    assert!(cls1.contains("dispatch_work"));
    let idx = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let r_rec = idx.get(&router_id).unwrap();
    assert!(
        r_rec
            .question_results
            .iter()
            .filter(|r| r.worker_id != w_id)
            .all(|r| r.summary_body.as_deref()
                != Some("这是禁止工具调用后的替代总结。")),
        "replacement text after illegal WorkEventBatch tool call must be discarded"
    );
    let lines = handle.session_lines(&router_id);
    assert!(lines.iter().any(|l| {
        matches!(l, ChatLine::Assistant { text, .. } if text.contains("部分 A 结论"))
    }));

    // Part B2: Valid longer synthesis creates locatable raw fold (`ChatLine::Reasoning`) under origin
    handle
        .submit_router_message(&router_id, 65008, "multi-long-synth")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("综合简报总结"))
                })
        },
        "longer synthesis projected",
    );
    let final_lines = handle.session_lines(&router_id);
    assert!(
        final_lines.iter().any(|l| {
            matches!(l, ChatLine::Reasoning { text, .. } if text.contains("短结论A") && text.contains("短结论B"))
        }),
        "longer optional summary must leave a locatable original full-text fold entry: {final_lines:?}"
    );
}

#[test]
fn s2_t2c_verbatim_markdown_read_dedup_links_newlines_and_reopen_no_rerun() {
    let root = temp_dir("s2-t2c-verbatim-paste");
    let gate = PromptGate::new();
    let w1_step = Arc::new(AtomicUsize::new(0));
    let w1_step_srv = Arc::clone(&w1_step);
    let tool_ret = Arc::new(Mutex::new(None::<String>));
    let tool_ret_srv = Arc::clone(&tool_ret);
    let expected_md = "    indented first line\n\nchat.status_error\n\n# 今日 AI 要闻简报\n\n## 核心进展\n- 模型推理效率提升  \n  - 保留两空格换行与子项缩进  \n  - 详情见 [OpenAI 公告](https://example.com/openai?a=1&b=2)\n\n```rust\nlet x = 42;\n```\n";

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            let worker_out = |filename: &str| {
                let out_dir = req
                    .system_prompt
                    .split("current turn output directory: ")
                    .nth(1)
                    .and_then(|s| s.split(". Use write_file").next())
                    .unwrap_or(".");
                std::path::Path::new(out_dir)
                    .join(filename)
                    .display()
                    .to_string()
            };
            if is_router_req(req) {
                if req.last_user == "检索今天 AI 要闻并生成简报"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-t2c-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "create news_brief.md",
                            "expected_files": ["news_brief.md"],
                            "mode": "read_write",
                            "request_id": "req-t2c-1"
                        }),
                    )]);
                }
                if req.last_user == "现在进展怎么样了？" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-t2c-stat".into(),
                            "query_work_status".into(),
                            json!({}),
                        )]);
                    }
                    return MockReply::Text(
                        "简报 news_brief.md 已生成并交付。".into(),
                    );
                }
                if req.last_user == "把刚才简报全文贴出来" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-t2c-paste-1".into(),
                            "query_work_status".into(),
                            json!({
                                "include_full_text": true
                            }),
                        )]);
                    }
                    let meta_val: Value = serde_json::from_str(
                        req.last_tool_result.as_deref().unwrap_or("{}"),
                    )
                    .unwrap_or_else(|_| json!({}));
                    if meta_val["deduplicated"] == false {
                        let aid = meta_val["artifact"]["artifact_id"]
                            .as_str()
                            .unwrap_or("")
                            .to_owned();
                        let wid = meta_val["artifact"]["work_id"]
                            .as_str()
                            .unwrap_or("")
                            .to_owned();
                        return MockReply::ToolCalls(vec![(
                            "c-t2c-paste-2".into(),
                            "query_work_status".into(),
                            json!({
                                "work_id": wid,
                                "artifact_id": aid,
                                "include_full_text": true
                            }),
                        )]);
                    }
                    *tool_ret_srv.lock().unwrap() =
                        req.last_tool_result.clone();
                    return MockReply::Text("已贴出简报全文。".into());
                }
                if req.last_user == "生成另一份简报"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-other".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "NO NEW BRIEF AVAILABLE",
                            "mode": "read_only",
                            "request_id": "req-t2c-other"
                        }),
                    )]);
                }
                if req.last_user == "贴出另一份全文" {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-other-paste".into(),
                            "query_work_status".into(),
                            json!({ "include_full_text": true }),
                        )]);
                    }
                    *tool_ret_srv.lock().unwrap() =
                        req.last_tool_result.clone();
                }
                return MockReply::Text(String::new());
            }
            if req.last_user.contains("NO NEW BRIEF AVAILABLE") {
                return MockReply::Text("此次没有产出文件。".into());
            }
            let n = w1_step_srv.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                return MockReply::ToolCalls(vec![(
                    "w-t2c-w".into(),
                    "write_file".into(),
                    json!({
                        "path": worker_out("news_brief.md"),
                        "content": expected_md
                    }),
                )]);
            }
            if n == 1 {
                return MockReply::ToolCalls(vec![(
                    "w-t2c-p".into(),
                    "publish_file".into(),
                    json!({
                        "path": "news_brief.md",
                        "delivery_key": "k-t2c-brief",
                        "display_name": "news_brief.md"
                    }),
                )]);
            }
            MockReply::Text("news_brief.md 已生成。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle.select_session(&router_id).unwrap();

    handle
        .submit_router_message(&router_id, 66001, "检索今天 AI 要闻并生成简报")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle
                    .child_works(&router_id)
                    .first()
                    .is_some_and(|w| w.state == ChildWorkState::Delivered)
        },
        "Turn 1 delivered",
    );
    let worker_calls_after_t1 = w1_step.load(Ordering::SeqCst);

    handle
        .submit_router_message(&router_id, 66002, "现在进展怎么样了？")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("已生成并交付"))
                })
        },
        "Turn 2 progress reply",
    );

    handle
        .submit_router_message(&router_id, 66003, "把刚才简报全文贴出来")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || !handle.has_busy_session() && tool_ret.lock().unwrap().is_some(),
        "Turn 3 verbatim paste settled",
    );

    let raw_tool_json = tool_ret.lock().unwrap().clone().unwrap();
    let parsed_tool: Value = serde_json::from_str(&raw_tool_json).unwrap();
    assert_eq!(parsed_tool["delivery_mode"], "inline_markdown");
    assert_eq!(parsed_tool["pasted_to_chat"], true);
    assert_eq!(parsed_tool["deduplicated"], true);
    assert!(
        !raw_tool_json.contains("模型推理效率提升"),
        "tool JSON must return metadata/status ONLY, never duplicate full text to LLM: {raw_tool_json}"
    );
    assert_eq!(
        w1_step.load(Ordering::SeqCst),
        worker_calls_after_t1,
        "full-text follow-up must reuse verified deliverable without re-running Worker"
    );

    let history = handle.chat_history();
    let t3_user_idx = history
        .rows
        .iter()
        .position(|l| matches!(l, ChatLine::User { text, .. } if text == "把刚才简报全文贴出来"))
        .unwrap();
    let t3_public: Vec<&str> = history.rows[t3_user_idx + 1..]
        .iter()
        .enumerate()
        .filter(|(rel, _)| {
            history.roles.get(t3_user_idx + 1 + rel).copied()
                == Some(flowy_agent::ChatLineRole::PublicReply)
        })
        .filter_map(|(_, line)| match line {
            ChatLine::ArtifactText { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        t3_public.len(),
        1,
        "same submission and artifact must project verbatim Markdown strictly once: {t3_public:?}"
    );
    assert_eq!(t3_public[0], expected_md);

    // Two distinct user turns requesting the same artifact must not suppress the second paste.
    *tool_ret.lock().unwrap() = None;
    handle
        .submit_router_message(&router_id, 66004, "把刚才简报全文贴出来")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || !handle.has_busy_session() && tool_ret.lock().unwrap().is_some(),
        "second distinct paste settled",
    );
    let after_second = handle.chat_history();
    assert_eq!(after_second.rows.iter().filter(|line| {
        matches!(line, ChatLine::ArtifactText { text } if text == expected_md)
    }).count(), 2);

    handle
        .submit_router_message(&router_id, 66005, "生成另一份简报")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|work| {
                    work.state == ChildWorkState::Completed
                        && work.delivered_artifact_ids.is_empty()
                })
        },
        "new task settled without an artifact",
    );
    *tool_ret.lock().unwrap() = None;
    handle
        .submit_router_message(&router_id, 66006, "贴出另一份全文")
        .unwrap();
    wait_until(
        Duration::from_secs(6),
        || !handle.has_busy_session() && tool_ret.lock().unwrap().is_some(),
        "missing artifact settled",
    );
    let missing: Value =
        serde_json::from_str(tool_ret.lock().unwrap().as_deref().unwrap())
            .unwrap();
    assert_eq!(
        missing["delivery_mode"], "none",
        "an older artifact must never replace a missing current one"
    );
    assert_eq!(handle.child_works(&router_id).len(), 2);

    // Cold reopen preserves each requested paste without running Worker again.
    drop(handle);
    let reopened =
        AgentHandle::with_config(root.to_path_buf(), server.config());
    reopened.select_session(&router_id).unwrap();
    let reopened_hist = reopened.chat_history();
    let pasted_count = reopened_hist
        .rows
        .iter()
        .filter(|l| matches!(l, ChatLine::ArtifactText { text } if text == expected_md))
        .count();
    assert_eq!(pasted_count, 2);
    assert_eq!(w1_step.load(Ordering::SeqCst), worker_calls_after_t1);
}

fn wait_for_router_line(
    handle: &AgentHandle,
    router_id: &str,
    what: &str,
    pred: impl Fn(&ChatLine) -> bool,
) -> Vec<ChatLine> {
    let deadline = std::time::Instant::now()
        + common::effective_wait_timeout(Duration::from_secs(10));
    loop {
        let lines = handle.session_lines(router_id);
        if lines.iter().any(&pred) {
            return lines;
        }
        assert!(std::time::Instant::now() < deadline, "{what}: {lines:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}
