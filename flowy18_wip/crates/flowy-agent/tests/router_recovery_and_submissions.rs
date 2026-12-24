//! Black-box public-API integration tests extracted from `handle/router_tests.rs`.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, now_ms, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent::{
    AcceptanceQueue, AgentHandle, AgentWorkspace, ChatLine, ChildWorkState,
    LlmConfig, MessageSource, QuestionTurnPhase, ReceiptState, SessionOrigin,
    SessionRole, TurnStatus,
};
use serde_json::json;

#[test]
fn stage4_legacy_unattributed_and_waiting_or_delivery_failed_recovery() {
    let root = temp_dir("stage4-legacy-waiting");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let card = flowy_agent_core::PendingCard::Disambiguation {
        card_id: "card-wait-1".into(),
        created_at_ms: now,
        prompt: "请选择版本".into(),
        impact_boundary: "只更新所选版本".into(),
        options: vec![flowy_agent_core::DisambiguationOption {
            object_id: "obj-1".into(),
            label: "版本 A".into(),
            anchor_summary: "v1 summary".into(),
            extension: "md".into(),
        }],
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    };

    let router_rec = flowy_agent_core::SessionRecord {
        id: "r-leg".into(),
        title: "Legacy Session".into(),
        titled: true,
        updated_at: now,
        role: flowy_agent_core::SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: "submission-00000000000000000000000000000001".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("问题一")],
                source: flowy_agent_core::MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "submission-00000000000000000000000000000002".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("问题二")],
                source: flowy_agent_core::MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        ],
        question_results: vec![flowy_agent_core::QuestionResultRecord {
            result_key: "legacy:w-old".into(),
            origin_message_id: None,
            worker_id: "w-old".into(),
            worker_title: "旧任务结果".into(),
            body: "旧归属历史结论：仍可在所属会话查看".into(),
            updated_at_ms: now,
            legacy_fallback: true,
            delivered_to_chat: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let wait_worker = flowy_agent_core::SessionRecord {
        id: "w-wait".into(),
        title: "等待选卡任务".into(),
        titled: true,
        updated_at: now,
        role: flowy_agent_core::SessionRole::Worker,
        root_session_id: Some("r-leg".into()),
        status: flowy_agent_core::TurnState::WaitingForUser,
        pending_cards: vec![card],
        ..Default::default()
    };

    let deliv_worker = flowy_agent_core::SessionRecord {
        id: "w-deliv-fail".into(),
        title: "交付失败任务".into(),
        titled: true,
        updated_at: now,
        role: flowy_agent_core::SessionRole::Worker,
        root_session_id: Some("r-leg".into()),
        status: flowy_agent_core::TurnState::Completed,
        delivery_commits: vec![flowy_agent_core::DeliveryCommit {
            session_id: "w-deliv-fail".into(),
            submission_id: "submission-00000000000000000000000000000099".into(),
            artifact_ids: vec!["missing-art-id".into()],
            completed_successfully: true,
            committed_at_ms: now,
            origin: flowy_agent_core::SessionOrigin::Home,
            origin_title_snapshot: "Home".into(),
            dependency: None,
        }],
        ..Default::default()
    };

    let core_idx = flowy_agent_core::SessionIndex {
        active: Some("r-leg".into()),
        sessions: vec![router_rec, wait_worker, deliv_worker],
        ..flowy_agent_core::SessionIndex::default()
    };
    core_idx.save(&root).unwrap();

    // Queue entries for waiting/delivery-failed settle as Completed BEFORE compaction.
    let queue = AcceptanceQueue::new(root.to_path_buf());
    for (sid, txt) in
        [("w-wait", "wait-brief"), ("w-deliv-fail", "deliv-brief")]
    {
        let r = queue.accept(Some(sid), txt, now).unwrap();
        queue.take(&r.id, "att-1", now, 5_000).unwrap();
        queue.complete(&r.id, "att-1", now + 1).unwrap();
    }
    {
        let path = root.join("runtime.sqlite");
        let db_path = flowy_core::persistence::windows_extended_path(&path);
        #[expect(
            clippy::disallowed_methods,
            reason = "test eviction on the normalized, isolated database path"
        )]
        let conn = rusqlite::Connection::open(db_path).unwrap();
        conn.create_scalar_function(
            "flowy_store_writer_version",
            0,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8
                | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
            |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
        )
        .unwrap();
        conn.execute(
            "DELETE FROM receipt_snapshots WHERE status='completed'",
            [],
        )
        .unwrap();
    }

    let handle = AgentHandle::new(root.to_path_buf());
    let lines = handle.session_lines("r-leg");
    let q1 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "问题一"),
        )
        .expect("Q1 line");
    let q2 = lines
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text == "问题二"),
        )
        .expect("Q2 line");
    let leg_hits: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(idx, l)| {
            matches!(l, ChatLine::Assistant { text, .. } if text.contains("旧归属历史结论"))
                .then_some(idx)
        })
        .collect();
    assert_eq!(
        leg_hits.len(),
        1,
        "legacy unattributed result must remain visible once in owning session: {lines:?}"
    );
    assert!(
        leg_hits[0] > q2 && !(q1 < leg_hits[0] && leg_hits[0] < q2),
        "legacy result without trustworthy origin must stay at session level instead of guessing between Q1 ({q1}) and Q2 ({q2}): {lines:?}"
    );
    assert_eq!(
        handle.root_pending_cards("r-leg").len(),
        1,
        "WaitingForUser task settled in queue must keep actionable PendingCard"
    );
    assert!(
        matches!(
            handle.session_status("w-deliv-fail"),
            TurnStatus::DeliveryFailed
        ),
        "DeliveryFailed task settled in queue must preserve DeliveryFailed recovery state, got {:?}",
        handle.session_status("w-deliv-fail")
    );
}

#[test]
fn step5_slow_network_correlated_timeline_and_timeout_isolation() {
    use std::io::{BufRead, BufReader, Write};
    use std::sync::mpsc;

    #[derive(Clone, Debug)]
    struct CapturedEvent(BTreeMap<String, String>);

    struct FieldVisitor<'a>(&'a mut BTreeMap<String, String>);
    impl tracing::field::Visit for FieldVisitor<'_> {
        fn record_debug(
            &mut self,
            field: &tracing::field::Field,
            value: &dyn std::fmt::Debug,
        ) {
            self.0.insert(
                field.name().to_owned(),
                format!("{value:?}").trim_matches('"').to_owned(),
            );
        }

        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.insert(field.name().to_owned(), value.to_owned());
        }

        fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
            self.0.insert(field.name().to_owned(), value.to_string());
        }

        fn record_bool(&mut self, field: &tracing::field::Field, value: bool) {
            self.0.insert(field.name().to_owned(), value.to_string());
        }
    }

    struct TimelineCollector {
        sink: std::sync::Arc<
            std::sync::Mutex<Option<mpsc::Sender<CapturedEvent>>>,
        >,
    }

    impl tracing::Subscriber for TimelineCollector {
        fn enabled(&self, meta: &tracing::Metadata<'_>) -> bool {
            meta.target() == "flowy.timeline"
        }

        fn new_span(
            &self,
            _span: &tracing::span::Attributes<'_>,
        ) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }

        fn record(
            &self,
            _span: &tracing::span::Id,
            _values: &tracing::span::Record<'_>,
        ) {
        }

        fn record_follows_from(
            &self,
            _span: &tracing::span::Id,
            _follows: &tracing::span::Id,
        ) {
        }

        fn event(&self, event: &tracing::Event<'_>) {
            if event.metadata().target() != "flowy.timeline" {
                return;
            }
            let mut fields = BTreeMap::new();
            let mut visitor = FieldVisitor(&mut fields);
            event.record(&mut visitor);
            if let Ok(guard) = self.sink.lock()
                && let Some(tx) = guard.as_ref()
            {
                let _ = tx.send(CapturedEvent(fields));
            }
        }

        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    static COLLECTOR_INIT: std::sync::Once = std::sync::Once::new();
    static COLLECTOR_SINK: std::sync::OnceLock<
        std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<CapturedEvent>>>>,
    > = std::sync::OnceLock::new();

    let sink = COLLECTOR_SINK
        .get_or_init(|| std::sync::Arc::new(std::sync::Mutex::new(None)))
        .clone();
    COLLECTOR_INIT.call_once(|| {
        let _ = tracing::subscriber::set_global_default(TimelineCollector {
            sink: std::sync::Arc::clone(&sink),
        });
    });

    struct SinkGuard(
        std::sync::Arc<std::sync::Mutex<Option<mpsc::Sender<CapturedEvent>>>>,
    );
    impl Drop for SinkGuard {
        fn drop(&mut self) {
            if let Ok(mut g) = self.0.lock() {
                *g = None;
            }
        }
    }

    let (tx, rx) = mpsc::channel::<CapturedEvent>();
    *sink.lock().unwrap() = Some(tx);
    let _guard = SinkGuard(sink);

    // Controlled local slow-response HTTP server:
    //   - /slow-ok sleeps 320ms then responds 200 JSON
    //   - /stall holds until shutdown (up to 30s safety cap) so cancel/timeout is deterministic
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let http_port = listener.local_addr().unwrap().port();
    let shutdown_srv = Arc::new(AtomicBool::new(false));
    let shutdown_srv_c = Arc::clone(&shutdown_srv);
    std::thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while !shutdown_srv_c.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let stop_conn = Arc::clone(&shutdown_srv_c);
                    std::thread::spawn(move || {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(
                                common::effective_wait_timeout(
                                    Duration::from_secs(5),
                                ),
                            ))
                            .unwrap();
                        let mut request_line = String::new();
                        let _ = BufReader::new(&mut stream)
                            .read_line(&mut request_line);
                        if request_line.starts_with("GET /slow-ok ") {
                            std::thread::sleep(Duration::from_millis(320));
                            let body =
                                r#"{"price":42.5,"source":"slow-local"}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        } else {
                            let deadline =
                                Instant::now() + Duration::from_secs(30);
                            while !stop_conn.load(Ordering::Acquire)
                                && Instant::now() < deadline
                            {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                        }
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    });

    let shell_tool = if cfg!(windows) { "powershell" } else { "bash" };
    let slow_url = format!("http://127.0.0.1:{http_port}/slow-ok");
    let stall_url = format!("http://127.0.0.1:{http_port}/stall");
    let slow_cmd = if cfg!(windows) {
        format!(
            "(Invoke-RestMethod -Uri '{slow_url}' -TimeoutSec 10) | ConvertTo-Json -Compress"
        )
    } else {
        format!("curl -sS --max-time 5 '{slow_url}'")
    };
    let stall_cmd = if cfg!(windows) {
        format!("(Invoke-RestMethod -Uri '{stall_url}' -TimeoutSec 10)")
    } else {
        format!("curl -sS --max-time 10 '{stall_url}'")
    };

    let root = temp_dir("step5-slow-diag");
    let ws = root.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let gate = PromptGate::new();

    let slow_cmd_c = slow_cmd;
    let stall_cmd_c = stall_cmd;
    let shell_c = shell_tool.to_owned();
    let slow_url_c = slow_url;
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _g| {
            if is_router_req(req) {
                if req.last_user == "查询受控慢接口行情"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-slow-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "slow-ok-probe",
                            "mode": "read_write",
                            "request_id": "req-slow-ok"
                        }),
                    )]);
                }
                if req.last_user == "超时降级测试"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-stall-timeout".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "stall-timeout-probe",
                            "mode": "read_write",
                            "request_id": "req-stall-timeout"
                        }),
                    )]);
                }
                if req.last_user == "慢请求中断测试"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-stall-cancel".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "stall-cancel-probe",
                            "mode": "read_write",
                            "request_id": "req-stall-cancel"
                        }),
                    )]);
                }
                if req.last_user.contains("[WorkEventBatch]") {
                    if req.last_user.contains("price=42.5") {
                        return MockReply::Text(format!(
                            "受控慢接口结果：price=42.5（来源：{slow_url_c}）"
                        ));
                    }
                    return MockReply::Text(
                        "部分行情抓取超时，未取到实时价格；可稍后重试。".into(),
                    );
                }
                return MockReply::Text("已派发。".into());
            }

            if req.last_user.contains("slow-ok-probe") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "w-slow-shell".into(),
                        shell_c.clone(),
                        json!({
                            "command": slow_cmd_c.clone(),
                            "timeout": if cfg!(windows) { 60.0 } else { 15.0 },
                            "description": "Fetch controlled slow endpoint"
                        }),
                    )]),
                    Some(result) if result.contains("42.5") => MockReply::Text(
                        format!("取得价格 price=42.5（来源：{slow_url_c}）"),
                    ),
                    Some(_) => {
                        MockReply::Text("未能取得受控慢接口价格。".into())
                    }
                };
            }
            if req.last_user.contains("stall-timeout-probe") {
                return match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "w-stall-shell".into(),
                        shell_c.clone(),
                        json!({
                            "command": stall_cmd_c.clone(),
                            "timeout": 1.0,
                            "description": "Probe stalled HTTP endpoint with short timeout"
                        }),
                    )]),
                    Some(_) => MockReply::Text(
                        "实时行情接口在 1 秒限时内超时，本次未能取到最新成交价；已有证据说明已完整保留。".into(),
                    ),
                };
            }
            // stall-cancel-probe: holds long shell tool until cancelled.
            match req.last_tool_result.as_deref() {
                None => MockReply::ToolCalls(vec![(
                    "w-cancel-shell".into(),
                    shell_c.clone(),
                    json!({
                        "command": stall_cmd_c.clone(),
                        "timeout": 10.0,
                        "description": "Stalled probe awaiting user cancel"
                    }),
                )]),
                Some(_) => MockReply::Text("cancelled".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    #[cfg(all(windows, target_arch = "x86_64"))]
    handle.bind_managed_runtime(flowy_runtime::Environment::for_shell_test(
        &root,
    ));
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-slow".into(),
            root: ws,
        })
        .unwrap();
    handle.set_autonomous_drain(true);

    // This probe measures transport timing, so explicitly authorize the loopback commands.
    handle
        .set_session_permission_mode(
            &router_id,
            flowy_agent::PermissionMode::FullAccess,
        )
        .unwrap();
    // 1. Controlled slow HTTP success (~320ms plus shell startup).
    handle
        .submit_router_message(&router_id, 9301, "查询受控慢接口行情")
        .unwrap();
    wait_until(
        common::shell_turn_timeout(Duration::from_secs(20)),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("42.5"))
                })
        },
        "slow-ok request returns grounded result",
    );

    // 2. Controlled stalled HTTP -> hits explicit 1s shell timeout and falls back gracefully.
    handle
        .submit_router_message(&router_id, 9302, "超时降级测试")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.session_lines(&router_id).iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("未能取到") || text.contains("超时"))
                })
        },
        "stalled HTTP hits short timeout and answers gracefully",
    );

    // 3. Cancel in-flight slow probe mid-tool.
    handle
        .submit_router_message(&router_id, 9303, "慢请求中断测试")
        .unwrap();
    wait_until(
        Duration::from_secs(5),
        || {
            handle
                .child_works(&router_id)
                .iter()
                .any(|w| w.state == ChildWorkState::Running)
        },
        "stall-cancel-probe worker enters running state",
    );
    let cancel_wid = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.state == ChildWorkState::Running)
        .unwrap()
        .work_id;
    std::thread::sleep(Duration::from_millis(200));
    let cancel_res = handle.cancel_work(&router_id, &cancel_wid).unwrap();
    assert_eq!(cancel_res.work_id, cancel_wid);

    shutdown_srv.store(true, Ordering::Release);

    let mut events = Vec::new();
    // The global subscriber receives parallel tests' events too. HTTP
    // events lack session IDs, so match this fixture's mock server.
    let llm_host = format!("http://{}", server.address);
    while let Ok(CapturedEvent(fields)) = rx.try_recv() {
        let belongs_to_fixture = if matches!(
            fields.get("event").map(String::as_str),
            Some("llm_http_start" | "llm_http_end")
        ) {
            fields.get("host") == Some(&llm_host)
        } else {
            fields.get("root_session_id").map(String::as_str)
                == Some(router_id.as_str())
        };
        if belongs_to_fixture {
            events.push(fields);
        }
    }

    let has_ev = |name: &str| {
        events
            .iter()
            .any(|m| m.get("event").map(String::as_str) == Some(name))
    };
    for required in [
        "llm_http_start",
        "llm_http_end",
        "dispatch_accepted",
        "claimed",
        "tool_start",
        "tool_end",
        "attempt_settled",
        "worker_committed",
        "cancelled",
    ] {
        assert!(
            has_ev(required),
            "missing timeline event `{required}` in captured events: {events:?}"
        );
    }
    assert!(
        !has_ev("work_event_batch_dispatched"),
        "single-worker simple completions must not trigger unnecessary WorkEventBatch turns: {events:?}"
    );

    // Verify slow-ok tool_end records true slow duration (>= 200ms), safe redaction, and correlation IDs.
    let slow_ok_end = events
        .iter()
        .find(|m| {
            m.get("event").map(String::as_str) == Some("tool_end")
                && m.get("tool").map(String::as_str) == Some(shell_tool)
                && m.get("call_id").map(String::as_str) == Some("w-slow-shell")
        })
        .expect("slow-ok tool_end event");
    assert_eq!(
        slow_ok_end.get("outcome").map(String::as_str),
        Some("ok"),
        "slow-ok tool must succeed: {slow_ok_end:?}"
    );
    let slow_ms: u64 = slow_ok_end
        .get("duration_ms")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    assert!(
        slow_ms >= 200,
        "controlled slow HTTP duration_ms expected >= 200ms, got {slow_ms}"
    );
    for key in [
        "receipt_id",
        "attempt_id",
        "work_id",
        "submission_id",
        "origin_message_id",
        "root_session_id",
    ] {
        assert!(
            slow_ok_end.get(key).is_some_and(|v| !v.is_empty()),
            "tool_end missing correlation field `{key}`: {slow_ok_end:?}"
        );
    }

    // Verify stalled tool_end logs explicit timeout/error (> 800ms) instead of ok.
    assert!(
        events.iter().any(|m| {
            m.get("event").map(String::as_str) == Some("tool_end")
                && m.get("tool").map(String::as_str) == Some(shell_tool)
                && matches!(
                    m.get("outcome").map(String::as_str),
                    Some("timeout" | "error")
                )
                && m.get("duration_ms")
                    .and_then(|s| s.parse::<u64>().ok())
                    .is_some_and(|d| d >= 800)
        }),
        "expected >= 800ms timeout/error tool_end event: {events:?}"
    );

    // Verify zero secret or raw query leakage in tool_start targets.
    assert!(
        events
            .iter()
            .filter(|m| m.get("event").map(String::as_str) == Some("tool_start"))
            .all(|m| {
                m.get("target")
                    .is_some_and(|t| t == "shell_http" || !t.contains("Invoke-RestMethod"))
            })
    );
}

#[test]
fn s2_t2_queued_followup_during_hung_summary_shows_waiting_and_drains_after_settle_or_fail()
 {
    for (summary_fails, staggered) in
        [(false, false), (true, false), (false, true)]
    {
        let root = temp_dir(if summary_fails {
            "s2-q-fail"
        } else {
            "s2-q-ok"
        });
        let gate = PromptGate::new();
        let server = RouterMockServer::start(
            Arc::clone(&gate),
            Arc::new(move |req, g| {
                if is_router_req(req) {
                    if req.last_user == "问题A多路汇总"
                        && req.last_tool_result.is_none()
                    {
                        return MockReply::ToolCalls(vec![
                            (
                                "q-a1".into(),
                                "dispatch_work".into(),
                                json!({"brief": "qa-part-1", "mode": "read_only", "request_id": "req-q-a1"}),
                            ),
                            (
                                "q-a2".into(),
                                "dispatch_work".into(),
                                json!({"brief": "qa-part-2", "mode": "read_only", "request_id": "req-q-a2"}),
                            ),
                        ]);
                    }
                    if req.last_user.starts_with("[WorkEventBatch]") {
                        let both = req.last_user.contains("A1 原始证据")
                            && req.last_user.contains("A2 原始证据");
                        if staggered && both {
                            g.enter_and_wait("t2-q-current");
                        } else {
                            g.enter_and_wait("t2-q-hold");
                        }
                        if summary_fails {
                            return MockReply::Error(
                                "upstream summary 503".into(),
                            );
                        }
                        if !both {
                            return MockReply::Text("仅见一路的阶段稿".into());
                        }
                        return MockReply::Text(
                            "汇总完成：A1 与 A2 两路结论一致。".into(),
                        );
                    }
                    if req.last_user == "等A总结时才提交的问题B" {
                        return MockReply::Text("来自B的直答结果。".into());
                    }
                    return MockReply::Text(String::new());
                }
                if req.last_user.contains("qa-part-1") {
                    return MockReply::Text(
                        "A1 原始证据（来源：https://example.test/qa1）".into(),
                    );
                }
                if req.last_user.contains("qa-part-2") {
                    if staggered {
                        g.enter_and_wait("t2-q-a2");
                    }
                    return MockReply::Text(
                        "A2 原始证据（来源：https://example.test/qa2）".into(),
                    );
                }
                MockReply::Text("ok".into())
            }),
        );

        let handle =
            AgentHandle::with_config(root.to_path_buf(), server.config());
        handle.set_autonomous_drain(true);
        let router_id = handle.create_router_session().unwrap();

        handle
            .submit_router_message(&router_id, 65001, "问题A多路汇总")
            .unwrap();
        gate.wait_for_key("t2-q-hold", Duration::from_secs(20));

        // Submit B WHILE A's [WorkEventBatch] is actively occupying single-lane Router.
        handle
            .submit_router_message(&router_id, 65002, "等A总结时才提交的问题B")
            .unwrap();
        assert_eq!(handle.pending_router_followups(&router_id).len(), 1);
        let h_queued = handle.chat_history();
        let b_idx = h_queued
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "等A总结时才提交的问题B"))
            .expect("queued user B must remain visible immediately");
        assert!(
            h_queued.question_statuses.iter().any(|s| {
                s.turn_index
                    == h_queued.rows[..=b_idx]
                        .iter()
                        .filter(|l| matches!(l, ChatLine::User { .. }))
                        .count()
                        - 1
                    && s.phase == QuestionTurnPhase::Queued
                    && s.work_id.is_none()
                    && s.card_id.is_none()
            }),
            "queued user B must expose real waiting/processing status: {:?}",
            h_queued.question_statuses
        );

        // A report sent before A2 finished cannot speak for both Workers.
        // Commit the two raw replies before releasing the first report.
        let both_visible = || {
            let history = handle.chat_history();
            ["A1 原始证据", "A2 原始证据"].iter().all(|part| {
                history.rows.iter().any(|row| {
                    matches!(row,
                    ChatLine::Assistant { text, .. } if text.contains(part))
                })
            })
        };
        gate.release("t2-q-a2");
        wait_until(
            Duration::from_secs(10),
            both_visible,
            "both original A replies",
        );

        // Release summary gate -> B drains automatically after A settles or fails!
        gate.release("t2-q-hold");
        if staggered {
            gate.wait_for_key("t2-q-current", Duration::from_secs(20));
            assert!(both_visible());
            let pending = handle.chat_history();
            assert!(pending.rows.iter().any(|row| matches!(row,
                ChatLine::Assistant { text, .. } if text.contains("来自B的直答结果"))));
            let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
            let records = &disk.get(&router_id).unwrap().question_results;
            assert_eq!(records.len(), 2);
            assert!(records.iter().all(|r| r.summary_body.is_none()));
            gate.release("t2-q-current");
        }
        wait_until(
            Duration::from_secs(10),
            || {
                handle.pending_router_followups(&router_id).is_empty()
                    && !handle.has_busy_session()
                    && handle.chat_history().rows.iter().any(|l| {
                        matches!(l, ChatLine::Assistant { text, .. } if text.contains("来自B的直答结果"))
                    })
            },
            "queued B consumed after A summary settles or fails",
        );

        if !summary_fails {
            // B has priority. A complete report may still be queued behind B.
            wait_until(
                Duration::from_secs(10),
                || {
                    handle.chat_history().rows.iter().any(|row| matches!(row,
                    ChatLine::Assistant { text, .. } if text.contains("汇总完成：A1 与 A2")))
                },
                "A report based on both current replies",
            );
        }
        let h_done = handle.chat_history();
        assert!(
            h_done.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("来自B的直答结果"))
            }),
            "B answer must appear after drain"
        );
        if staggered {
            assert_eq!(
                server
                    .recorded()
                    .iter()
                    .filter(|req| req.last_user.starts_with("[WorkEventBatch]"))
                    .count(),
                2
            );
        }
        if summary_fails {
            assert!(
                h_done.rows.iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("A1 原始证据"))
                }) && h_done.rows.iter().any(|l| {
                    matches!(l, ChatLine::Assistant { text, .. } if text.contains("A2 原始证据"))
                }),
                "when optional summary fails, raw A evidence must remain visible: {:?}",
                h_done.rows
            );
        } else {
            assert!(h_done.rows.iter().any(|l| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("汇总完成：A1 与 A2"))
            }));
        }
    }
}

#[test]
fn pr3_case_c_legacy_compat_requires_persisted_evidence_and_preserves_legacy_fallback_across_restart()
 {
    let root = temp_dir("pr3-case-c-legacy-compat");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    // 1. Genuine pre-S2 persisted Router turn (unversioned worker + persisted
    //    `work_event_batch` reply in `messages`, no `QuestionResultRecord` for it).
    let r_old = "r-pr3-old-compat";
    let w_old = "w-pr3-old-unversioned";
    let old_q1 = "submission-00000000000000000000000000000c01";

    let old_router = flowy_agent_core::SessionRecord {
        id: r_old.into(),
        title: "Old Pre-S2 Router".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        dispatch_requests: BTreeMap::from([(
            "req-old-1".into(),
            flowy_agent_core::DispatchRecord {
                request_id: "req-old-1".into(),
                fingerprint: "fp-old-1".into(),
                worker_id: w_old.into(),
                receipt_id: "rcpt-old-1".into(),
                origin_message_id: Some(old_q1.into()),
                dispatch_identity: None,
                created_at_ms: now,
            },
        )]),
        messages: vec![
            flowy_agent_core::Message {
                id: old_q1.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "旧版问题一",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-tool".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::ToolCall {
                    id: "tc-old-1".into(),
                    name: "dispatch_work".into(),
                    arguments: json!({ "brief": "old work" }).to_string(),
                }],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-tr".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id: "tc-old-1".into(),
                    content: vec![flowy_agent_core::ContentBlock::text(
                        r#"{"work_id":"w-pr3-old-unversioned","receipt_id":"rcpt-old-1","status":"queued"}"#,
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "dispatch_work".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已派发旧任务。",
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
            flowy_agent_core::Message {
                id: "msg-old-batch".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "[WorkEventBatch]\ncompleted",
                )],
                source: MessageSource::SystemEvent {
                    event_kind: "work_event_batch".into(),
                },
                display_text: Some(String::new()),
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-query".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::ToolCall {
                    id: "tc-old-query".into(),
                    name: "query_work_status".into(),
                    arguments: "{}".into(),
                }],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-query-result".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id: "tc-old-query".into(),
                    content: vec![flowy_agent_core::ContentBlock::text(
                        "completed",
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "query_work_status".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-old-final".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "旧会话正式最终回复",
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
            flowy_agent_core::Message {
                id: "submission-00000000000000000000000000000cff".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "New question after upgrade",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-modern-direct".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "New direct answer",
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
        question_results: vec![flowy_agent_core::QuestionResultRecord {
            result_key: "sub:unattributed-after-upgrade".into(),
            worker_id: "w-after-upgrade".into(),
            body: "private worker result after upgrade".into(),
            updated_at_ms: now,
            ..Default::default()
        }],
        ..Default::default()
    };
    let old_worker = flowy_agent_core::SessionRecord {
        id: w_old.into(),
        title: "旧版子任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(r_old.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: None,
        ..Default::default()
    };

    // 2. New S2 Router turn whose Worker is completed (`active_task_version: Some(1)`)
    //    but `question_results` is empty -> temporary Router ack must stay `Process`!
    let r_new = "r-pr3-new-empty";
    let w_new = "w-pr3-new-v1";
    let new_q1 = "submission-00000000000000000000000000000c02";

    let new_router = flowy_agent_core::SessionRecord {
        id: r_new.into(),
        title: "New S2 Router Empty Results".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        dispatch_requests: BTreeMap::from([(
            "req-new-1".into(),
            flowy_agent_core::DispatchRecord {
                request_id: "req-new-1".into(),
                fingerprint: "fp-new-1".into(),
                worker_id: w_new.into(),
                receipt_id: "rcpt-new-1".into(),
                origin_message_id: Some(new_q1.into()),
                dispatch_identity: None,
                created_at_ms: now,
            },
        )]),
        messages: vec![
            flowy_agent_core::Message {
                id: new_q1.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "新版问题一",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-new-tool".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::ToolCall {
                    id: "tc-new-1".into(),
                    name: "dispatch_work".into(),
                    arguments: json!({ "brief": "new work" }).to_string(),
                }],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-new-tr".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id: "tc-new-1".into(),
                    content: vec![flowy_agent_core::ContentBlock::text(
                        r#"{"work_id":"w-pr3-new-v1","receipt_id":"rcpt-new-1","status":"queued"}"#,
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "dispatch_work".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-new-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已派发新任务，请稍候。",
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
        ..Default::default()
    };
    let new_worker = flowy_agent_core::SessionRecord {
        id: w_new.into(),
        title: "新版子任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(r_new.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        ..Default::default()
    };

    // 3. Persisted pre-S2 `legacy_fallback: true` record stays visible once at
    //    session level across restarts (including boot recovery from `delivered_to_chat: false`).
    let r_leg = "r-pr3-leg-persist";
    let leg_router = flowy_agent_core::SessionRecord {
        id: r_leg.into(),
        title: "Persisted Legacy Fallback".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: "submission-00000000000000000000000000000c11".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "历史提问一",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "submission-00000000000000000000000000000c12".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "历史提问二",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-direct-after-legacy-error".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "Direct answer after old failure",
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
        question_results: vec![
            flowy_agent_core::QuestionResultRecord {
                result_key: "legacy:w-persisted-old".into(),
                origin_message_id: None,
                worker_id: "w-persisted-old".into(),
                worker_title: "历史结论".into(),
                body: "存量历史回退结论：保持会话级单次展示".into(),
                updated_at_ms: now,
                legacy_fallback: true,
                delivered_to_chat: false,
                ..Default::default()
            },
            flowy_agent_core::QuestionResultRecord {
                result_key: "legacy:error".into(),
                worker_id: "w-old-error".into(),
                legacy_fallback: true,
                is_error: true,
                body: "chat.status_error".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(r_old.into()),
        sessions: vec![
            old_router, old_worker, new_router, new_worker, leg_router,
        ],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    for round in ["first-boot", "second-boot"] {
        let handle = AgentHandle::new(root.to_path_buf());

        // (1) Genuine pre-S2 turn promotes its persisted work_event_batch reply.
        handle.select_session(r_old).unwrap();
        let old_hist = handle.chat_history();
        let old_final_pos = old_hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("旧会话正式最终回复")))
            .expect("pre-S2 final reply row");
        assert_eq!(
            old_hist.roles.get(old_final_pos).copied(),
            Some(flowy_agent::ChatLineRole::PublicReply),
            "{round}: genuine pre-S2 work_event_batch reply must stay PublicReply"
        );
        let old_ack_pos = old_hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("已派发旧任务")))
            .expect("pre-S2 ack row");
        assert_eq!(
            old_hist.roles.get(old_ack_pos).copied(),
            Some(flowy_agent::ChatLineRole::Process),
            "{round}: pre-S2 dispatch ack must stay Process"
        );

        let modern_direct = old_hist
            .rows
            .iter()
            .position(|line| matches!(line, ChatLine::Assistant { text, .. } if text == "New direct answer"))
            .expect("direct answer after upgrade");
        assert_eq!(
            old_hist.roles[modern_direct],
            flowy_agent::ChatLineRole::PublicReply
        );
        assert!(old_hist.rows.iter().all(|line| {
            !matches!(line, ChatLine::Assistant { text, .. } if text.contains("private worker result after upgrade"))
        }));

        // (2) New S2 turn with empty `question_results` must NOT promote Router ack.
        handle.select_session(r_new).unwrap();
        let new_hist = handle.chat_history();
        let new_ack_pos = new_hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::Assistant { text, .. } if text.contains("已派发新任务")))
            .expect("new S2 ack row");
        assert_eq!(
            new_hist.roles.get(new_ack_pos).copied(),
            Some(flowy_agent::ChatLineRole::Process),
            "{round}: new S2 empty-results turn must not misclassify dispatch ack as PublicReply: {:?}",
            new_hist.roles
        );

        // (3) Persisted `legacy_fallback: true` stays visible strictly once at session tail.
        handle.select_session(r_leg).unwrap();
        let legacy_history = handle.chat_history();
        let direct = legacy_history.rows.iter().position(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text == "Direct answer after old failure")
        }).expect("legacy session must retain its new direct answer");
        assert_eq!(
            legacy_history.roles[direct],
            flowy_agent::ChatLineRole::PublicReply
        );
        let trailing_status = legacy_history
            .rows
            .iter()
            .position(|line| {
                matches!(line, ChatLine::Status { text } if text == "chat.status_error")
            })
            .expect("trailing legacy_fallback error status row");
        assert_eq!(
            legacy_history.roles[trailing_status],
            flowy_agent::ChatLineRole::HostFact,
            "{round}: trailing legacy_fallback ChatLine::Status must be HostFact, never PublicReply: {:?}",
            legacy_history.roles
        );
        assert!(!legacy_history.question_statuses.iter().any(|status| {
            status.turn_index == 1
                && status.phase == flowy_agent::QuestionTurnPhase::Failed
        }));
        let leg_lines = handle.session_lines(r_leg);
        let q2_pos = leg_lines
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text == "历史提问二"))
            .expect("legacy Q2 row");
        let hits: Vec<usize> = leg_lines
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                matches!(l, ChatLine::Assistant { text, .. } if text.contains("存量历史回退结论"))
                    .then_some(i)
            })
            .collect();
        assert_eq!(
            hits.len(),
            1,
            "{round}: persisted legacy_fallback record must appear strictly once: {leg_lines:?}"
        );
        assert!(
            hits[0] > q2_pos,
            "{round}: persisted legacy_fallback record must stay at session level after Q2: {leg_lines:?}"
        );
    }
}

#[test]
fn pr3_late_post_s2_work_event_batch_after_turn2_never_overwrites_turn2_across_restart()
 {
    let root = temp_dir("pr3-late-s2-batch-after-turn2");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-late-s2";
    let w1_id = "w-pr3-late-s2-1";
    let w2_id = "w-pr3-late-s2-2";
    let q1_id = "submission-00000000000000000000000000000d01";
    let q2_id = "submission-00000000000000000000000000000d02";

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "Late Post-S2 Synthesis Isolation".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        dispatch_requests: BTreeMap::from([
            (
                "req-late-1".into(),
                flowy_agent_core::DispatchRecord {
                    request_id: "req-late-1".into(),
                    fingerprint: "fp-late-1".into(),
                    worker_id: w1_id.into(),
                    receipt_id: "rcpt-late-1".into(),
                    origin_message_id: Some(q1_id.into()),
                    dispatch_identity: None,
                    created_at_ms: now,
                },
            ),
            (
                "req-late-2".into(),
                flowy_agent_core::DispatchRecord {
                    request_id: "req-late-2".into(),
                    fingerprint: "fp-late-2".into(),
                    worker_id: w2_id.into(),
                    receipt_id: "rcpt-late-2".into(),
                    origin_message_id: Some(q1_id.into()),
                    dispatch_identity: None,
                    created_at_ms: now,
                },
            ),
        ]),
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：并发汇总两份数据",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-q1-tc".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![
                    flowy_agent_core::ContentBlock::ToolCall {
                        id: "tc-late-1".into(),
                        name: "dispatch_work".into(),
                        arguments: json!({ "brief": "part 1" }).to_string(),
                    },
                    flowy_agent_core::ContentBlock::ToolCall {
                        id: "tc-late-2".into(),
                        name: "dispatch_work".into(),
                        arguments: json!({ "brief": "part 2" }).to_string(),
                    },
                ],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-q1-tr1".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id: "tc-late-1".into(),
                    content: vec![flowy_agent_core::ContentBlock::text(
                        r#"{"work_id":"w-pr3-late-s2-1","receipt_id":"rcpt-late-1","status":"queued"}"#,
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "dispatch_work".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-q1-tr2".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::ToolResult {
                    tool_call_id: "tc-late-2".into(),
                    content: vec![flowy_agent_core::ContentBlock::text(
                        r#"{"work_id":"w-pr3-late-s2-2","receipt_id":"rcpt-late-2","status":"queued"}"#,
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
                source: MessageSource::Tool {
                    tool: "dispatch_work".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-q1-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已派发两路汇总任务。",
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
            // Turn 2: direct-answer turn (zero workers; NOT in `covered`).
            flowy_agent_core::Message {
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二：17 乘以 23 等于多少？",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text("391")],
                source: MessageSource::Model {
                    provider: "openai".into(),
                    model: "mock".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            // Turn 1's post-S2 stage-synthesis `[WorkEventBatch]` finishes
            // chronologically AFTER Turn 2 (`delivered_via_router_message: false`).
            flowy_agent_core::Message {
                id: "msg-late-batch".into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "[WorkEventBatch]\ncompleted",
                )],
                source: MessageSource::SystemEvent {
                    event_kind: "work_event_batch".into(),
                },
                display_text: Some(String::new()),
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-late-batch-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一晚到综合总结：绝不能覆盖 391",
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
        question_results: vec![
            flowy_agent_core::QuestionResultRecord {
                result_key: "receipt:rcpt-late-1".into(),
                origin_message_id: Some(q1_id.into()),
                worker_id: w1_id.into(),
                worker_title: "子任务一".into(),
                receipt_id: Some("rcpt-late-1".into()),
                contract_revision: 1,
                body: "分部数据 A=10".into(),
                updated_at_ms: now,
                legacy_fallback: false,
                delivered_to_chat: true,
                delivered_via_router_message: false,
                summary_body: Some("问题一两路综合结论".into()),
                summary_contract_revision: Some(1),
                summary_result_keys: vec![
                    "receipt:rcpt-late-1".into(),
                    "receipt:rcpt-late-2".into(),
                ],
                ..Default::default()
            },
            flowy_agent_core::QuestionResultRecord {
                result_key: "receipt:rcpt-late-2".into(),
                origin_message_id: Some(q1_id.into()),
                worker_id: w2_id.into(),
                worker_title: "子任务二".into(),
                receipt_id: Some("rcpt-late-2".into()),
                contract_revision: 1,
                body: "分部数据 B=20".into(),
                updated_at_ms: now,
                legacy_fallback: false,
                delivered_to_chat: true,
                delivered_via_router_message: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let mk_worker = |id: &str| flowy_agent_core::SessionRecord {
        id: id.into(),
        title: id.into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, mk_worker(w1_id), mk_worker(w2_id)],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    for round in ["cold-boot-1", "cold-boot-2"] {
        let handle = AgentHandle::new(root.to_path_buf());
        handle.select_session(router_id).unwrap();
        let hist = handle.chat_history();

        let q1_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("并发汇总")))
            .expect("Q1 row");
        let q2_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("17 乘以 23")))
            .expect("Q2 row");

        // Turn 1 keeps its anchored summary under Q1.
        let turn1_public: Vec<&ChatLine> = hist.rows[q1_pos + 1..q2_pos]
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q1_pos + 1 + rel).copied()
                    == Some(flowy_agent::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn1_public.len(),
            1,
            "{round}: Turn 1 must keep its single anchored summary: {turn1_public:?}"
        );
        assert!(
            matches!(turn1_public[0], ChatLine::Assistant { text, .. } if text.contains("问题一两路综合结论")),
            "{round}: Turn 1 PublicReply mismatch: {turn1_public:?}"
        );

        // Turn 2's direct reply `"391"` must NEVER be overwritten or demoted by
        // Turn 1's late-arriving `[WorkEventBatch]` synthesis reply!
        let turn2_rows = &hist.rows[q2_pos + 1..];
        let turn2_public: Vec<&ChatLine> = turn2_rows
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q2_pos + 1 + rel).copied()
                    == Some(flowy_agent::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn2_public.len(),
            1,
            "{round}: Turn 2 must have strictly 1 PublicReply (`391`): {turn2_rows:?} roles={:?}",
            &hist.roles[q2_pos + 1..]
        );
        assert!(
            matches!(turn2_public[0], ChatLine::Assistant { text, .. } if text == "391"),
            "{round}: Turn 2 PublicReply must remain `391`: {turn2_public:?}"
        );
        assert!(
            !hist.rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("绝不能覆盖 391")
            )),
            "{round}: late post-S2 WorkEventBatch reply must not leak into chat rows: {:?}",
            hist.rows
        );
        assert!(
            !handle.session_lines(router_id).iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("绝不能覆盖 391")
            )),
            "{round}: late post-S2 WorkEventBatch reply must not leak into session_lines"
        );
    }
}

#[test]
fn composer_structured_submission_propagates_skills_refs_and_readonly_attachments_to_worker()
 {
    use flowy_agent_core::{
        AttachmentReference, ContextReference, PromptSubmission,
        SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("p1-1-propagation");
    let data_root = root.join("data");
    let staged_dir = data_root.join("composer_staged");
    let external_dir = root.join("external_attachments");
    let forbidden_dir = root.join("forbidden_secrets");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::create_dir_all(&external_dir).unwrap();
    std::fs::create_dir_all(&forbidden_dir).unwrap();

    let authorized_note = external_dir.join("authorized_note.txt");
    let forbidden_note = forbidden_dir.join("forbidden_note.txt");
    let staged_paste = staged_dir.join("paste-e2e.txt");
    let unwhitelisted_staged = staged_dir.join("other-session-secret.txt");
    std::fs::write(&authorized_note, "SECRET_AUTHORIZED_TOKEN_42").unwrap();
    std::fs::write(&forbidden_note, "FORBIDDEN_TOKEN_99").unwrap();
    std::fs::write(&staged_paste, "STAGED_PASTE_TOKEN_77").unwrap();
    std::fs::write(&unwhitelisted_staged, "FORBIDDEN_STAGED_TOKEN_88").unwrap();

    let escape_junc = staged_dir.join("escape_junc");
    create_router_test_dir_link(&escape_junc, &forbidden_dir);
    let escaped_note = escape_junc.join("forbidden_note.txt");

    let alpha_root = root.join("skills/alpha");
    let beta_root = root.join("skills/beta");
    std::fs::create_dir_all(&alpha_root).unwrap();
    std::fs::create_dir_all(&beta_root).unwrap();
    std::fs::write(
        alpha_root.join("SKILL.md"),
        "---\nname: alpha\n---\nAlpha instructions.",
    )
    .unwrap();
    std::fs::write(
        beta_root.join("SKILL.md"),
        "---\nname: beta\n---\nBeta instructions.",
    )
    .unwrap();

    let skills = vec![
        InstalledSkill {
            id: parse_skill_id("owner", "alpha", "1.0.0").unwrap(),
            name: "alpha".into(),
            description: "Alpha skill".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: alpha_root.clone(),
            skill_path: alpha_root.join("SKILL.md"),
            content: "---\nname: alpha\n---\nAlpha instructions.".into(),
            auto_invoke: false,
            scripts_enabled: false,
            origin: InstallOrigin::Community,
            latest_version: Some("1.0.0".into()),
        },
        InstalledSkill {
            id: parse_skill_id("owner", "beta", "1.0.0").unwrap(),
            name: "beta".into(),
            description: "Beta skill".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: beta_root.clone(),
            skill_path: beta_root.join("SKILL.md"),
            content: "---\nname: beta\n---\nBeta instructions.".into(),
            auto_invoke: false,
            scripts_enabled: true,
            origin: InstallOrigin::Community,
            latest_version: Some("1.0.0".into()),
        },
    ];

    let shell_tool = if cfg!(windows) { "powershell" } else { "bash" };
    let worker1_step = Arc::new(AtomicUsize::new(0));
    let worker1_results = Arc::new(Mutex::new(Vec::<String>::new()));
    let worker1_prompt = Arc::new(Mutex::new(String::new()));
    let router_turn1_system = Arc::new(Mutex::new(String::new()));
    let router_turn1_user = Arc::new(Mutex::new(String::new()));
    let worker2_result = Arc::new(Mutex::new(String::new()));
    let worker2_prompt = Arc::new(Mutex::new(String::new()));

    let w1_step_c = Arc::clone(&worker1_step);
    let w1_results_c = Arc::clone(&worker1_results);
    let w1_prompt_c = Arc::clone(&worker1_prompt);
    let r1_sys_c = Arc::clone(&router_turn1_system);
    let r1_usr_c = Arc::clone(&router_turn1_user);
    let w2_res_c = Arc::clone(&worker2_result);
    let w2_prompt_c = Arc::clone(&worker2_prompt);
    let auth_path_str = authorized_note.display().to_string();
    let staged_path_str = staged_paste.display().to_string();
    let promoted_paste_path = Arc::new(Mutex::new(String::new()));
    let promoted_paste_w1 = Arc::clone(&promoted_paste_path);
    let promoted_paste_w2 = Arc::clone(&promoted_paste_path);
    let unwhitelisted_staged_str = unwhitelisted_staged.display().to_string();
    let forbidden_path_str = forbidden_note.display().to_string();
    let escaped_path_str = escaped_note.display().to_string();
    let alpha_script_cmd = format!(
        "python \"{}\"",
        alpha_root.join("scripts").join("run.py").display()
    );

    let extract_context_path = |prompt: &str, marker: &str| -> String {
        prompt
            .lines()
            .find(|line| line.contains(marker))
            .and_then(|line| {
                let after = line.split("path=").nth(1)?;
                Some(
                    after
                        .split(" preview=")
                        .next()
                        .unwrap_or(after)
                        .trim()
                        .to_owned(),
                )
            })
            .unwrap_or_default()
    };

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("inspect attached notes") {
                    if req.last_tool_result.is_none() {
                        *r1_sys_c.lock().unwrap() = req
                            .dynamic_context_tail
                            .clone()
                            .unwrap_or_default();
                        assert!(
                            !req.system_prompt
                                .contains("[ActiveTurnSubmissionContext]"),
                            "L0 system_prompt must stay stable without volatile submission context"
                        );
                        *r1_usr_c.lock().unwrap() = req.last_user.clone();
                        return MockReply::ToolCalls(vec![(
                            "call-disp-sub-1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-task-1 inspect files",
                                "mode": "read_write",
                                "request_id": "req-sub-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-1".into());
                }
                if req.last_user.contains("plain second turn") {
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "call-disp-plain-2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-task-2 no-attachments",
                                "mode": "read_only",
                                "request_id": "req-plain-2"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-2".into());
                }
                return MockReply::Text("router-ack".into());
            }

            if req.last_user.contains("worker-task-1") {
                if let Some(res) = &req.last_tool_result {
                    w1_results_c.lock().unwrap().push(res.clone());
                } else {
                    *w1_prompt_c.lock().unwrap() = req.last_user.clone();
                    let extracted = extract_context_path(
                        &req.last_user,
                        "pasted_snippet (read_only):",
                    );
                    *promoted_paste_w1.lock().unwrap() = extracted;
                }
                let step = w1_step_c.fetch_add(1, Ordering::SeqCst);
                // Interleave the positive `t-read-staged` check between the first 3
                // and last 2 negative security probes so this harness exercises all 7
                // checks without tripping CycleGuard::ConsecutiveAllErrors (>= 4 at 24 turns).
                return match step {
                    0 => MockReply::ToolCalls(vec![(
                        "t-read-auth".into(),
                        "read_file".into(),
                        json!({ "path": auth_path_str }),
                    )]),
                    1 => MockReply::ToolCalls(vec![(
                        "t-read-unwhitelisted-staged".into(),
                        "read_file".into(),
                        json!({ "path": unwhitelisted_staged_str }),
                    )]),
                    2 => MockReply::ToolCalls(vec![(
                        "t-read-junc".into(),
                        "read_file".into(),
                        json!({ "path": escaped_path_str }),
                    )]),
                    3 => MockReply::ToolCalls(vec![(
                        "t-write-auth".into(),
                        "write_file".into(),
                        json!({ "path": auth_path_str, "content": "TAMPERED" }),
                    )]),
                    4 => {
                        let target = promoted_paste_w1.lock().unwrap().clone();
                        MockReply::ToolCalls(vec![(
                            "t-read-staged".into(),
                            "read_file".into(),
                            json!({ "path": target }),
                        )])
                    }
                    5 => MockReply::ToolCalls(vec![(
                        "t-shell-blocked".into(),
                        shell_tool.into(),
                        json!({ "command": alpha_script_cmd }),
                    )]),
                    6 => MockReply::ToolCalls(vec![(
                        "t-grep-forbid".into(),
                        "grep".into(),
                        json!({ "path": forbidden_path_str, "pattern": "FORBIDDEN" }),
                    )]),
                    _ => {
                        g.record_arrival("worker-1-done");
                        MockReply::Text("worker-1-complete".into())
                    }
                };
            }

            if req.last_user.contains("worker-task-2") {
                if let Some(res) = &req.last_tool_result {
                    *w2_res_c.lock().unwrap() = res.clone();
                    g.record_arrival("worker-2-done");
                    return MockReply::Text("worker-2-complete".into());
                }
                *w2_prompt_c.lock().unwrap() = req.last_user.clone();
                let promoted_target = promoted_paste_w2.lock().unwrap().clone();
                let target = if promoted_target.is_empty() {
                    staged_path_str.clone()
                } else {
                    promoted_target
                };
                return MockReply::ToolCalls(vec![(
                    "t-leak-probe".into(),
                    "read_file".into(),
                    json!({ "path": target }),
                )]);
            }

            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root.clone(), server.config());
    #[cfg(all(windows, target_arch = "x86_64"))]
    handle.bind_managed_runtime(flowy_runtime::Environment::for_shell_test(
        &data_root,
    ));
    handle.replace_skill_catalog(skills);
    handle.set_autonomous_drain(true);

    let generation = handle.context_generation();
    let submission = PromptSubmission {
        text: "inspect attached notes".into(),
        display_text: Some("/alpha /beta inspect attached notes".into()),
        skills: vec![
            SkillInvocationRef {
                skill_id: "owner/alpha".into(),
                display_label: "alpha".into(),
            },
            SkillInvocationRef {
                skill_id: "owner/beta".into(),
                display_label: "beta".into(),
            },
            SkillInvocationRef {
                skill_id: "alpha".into(),
                display_label: "alpha-dup".into(),
            },
        ],
        references: vec![
            ContextReference::ExternalUrl {
                url: "https://example.com/brief".into(),
                display_label: Some("Brief Spec".into()),
            },
            ContextReference::PastedSnippet {
                staging_id: "paste-e2e".into(),
                staged_path: Some(staged_paste.clone()),
                byte_len: 21,
                line_count: 1,
                preview: Some("STAGED_PASTE_TOKEN_77".into()),
            },
        ],
        attachments: vec![AttachmentReference {
            path: authorized_note.clone(),
            mime: "text/plain".into(),
            display_name: "authorized_note.txt".into(),
            byte_len: 26,
            staged: false,
        }],
        quote: None,
    };

    let router_id = handle
        .submit_router_submission_if_active(
            90101, submission, None, generation, None,
        )
        .expect("submit structured submission");
    wait_idle(&handle, &router_id, "router turn 1 settled");

    let works_1 = handle.child_works(&router_id);
    assert_eq!(works_1.len(), 1);
    let worker_1 = works_1[0].work_id.clone();
    gate.wait_for_key(
        "worker-1-done",
        common::shell_turn_timeout(Duration::from_secs(15)),
    );
    wait_idle(&handle, &worker_1, "worker 1 finished all checks");

    // Verify staged paste was promoted into session_attachments/<router_id>/.
    assert!(
        !flowy_core::fs::exists(&staged_paste).unwrap_or(false),
        "staged paste must be moved out of composer_staged"
    );
    assert!(
        flowy_core::fs::is_file(
            data_root
                .join("session_attachments")
                .join(&router_id)
                .join("paste-e2e.txt")
        ),
        "promoted paste must live under session_attachments/<router_id>"
    );
    assert!(
        promoted_paste_path
            .lock()
            .unwrap()
            .contains("session_attachments"),
        "Worker must receive promoted session_attachments path"
    );

    // Verify Router saw structured turn context and projected readable display_text.
    let r1_sys = router_turn1_system.lock().unwrap().clone();
    let r1_usr = router_turn1_user.lock().unwrap().clone();
    assert!(r1_sys.contains("[ActiveTurnSubmissionContext]"));
    assert!(r1_sys.contains("authorized_note.txt"));
    assert!(r1_usr.contains("<skill name=\"alpha\""));
    assert!(r1_usr.contains("<skill name=\"beta\""));
    assert!(r1_usr.contains("[SubmissionContext]"));
    assert!(r1_usr.contains("https://example.com/brief"));
    assert!(
        handle
            .session_lines(&router_id)
            .iter()
            .any(|line| matches!(
                line,
                ChatLine::User { text, .. } if text == "/alpha /beta inspect attached notes"
            )),
        "live projection must render readable display_text"
    );

    // Verify Worker 1 inherited both skills + context references + attachments.
    let w1_p = worker1_prompt.lock().unwrap().clone();
    assert!(w1_p.contains("<skill name=\"alpha\""));
    assert!(w1_p.contains("<skill name=\"beta\""));
    assert!(w1_p.contains("https://example.com/brief"));
    assert!(w1_p.contains("authorized_note.txt"));

    // Verify all 7 security/positive tool outcomes on Worker 1.
    let results = worker1_results.lock().unwrap().clone();
    assert_eq!(results.len(), 7, "expected 7 tool results, got {results:?}");
    assert!(
        results[0].contains("SECRET_AUTHORIZED_TOKEN_42"),
        "Worker must read authorized external attachment: {}",
        results[0]
    );
    assert!(
        !results[1].contains("FORBIDDEN_STAGED_TOKEN_88")
            && results[1].contains("path escapes the working directory"),
        "Worker must reject unwhitelisted composer_staged file: {}",
        results[1]
    );
    assert!(
        !results[2].contains("FORBIDDEN_TOKEN_99")
            && results[2].contains("path escapes the working directory"),
        "Worker must reject junction/symlink escape: {}",
        results[2]
    );
    assert!(
        results[3].contains("path escapes the working directory"),
        "Worker must reject writes to authorized read-only attachment: {}",
        results[3]
    );
    assert_eq!(
        std::fs::read_to_string(&authorized_note).unwrap(),
        "SECRET_AUTHORIZED_TOKEN_42",
        "authorized attachment must remain unmodified"
    );
    assert!(
        results[4].contains("STAGED_PASTE_TOKEN_77"),
        "Worker must read authorized session_attachments file: {}",
        results[4]
    );
    assert!(
        results[5].contains("does not have script permission"),
        "Worker must enforce inherited skill script permission: {}",
        results[5]
    );
    assert!(
        !results[6].contains("FORBIDDEN_TOKEN_99")
            && results[6].contains("path escapes the working directory"),
        "Worker grep must reject unauthorized outside file: {}",
        results[6]
    );

    // Turn 2 (plain submission without attachments/skills) must NOT inherit Turn 1's privileges.
    let gen2 = handle.context_generation();
    handle
        .submit_router_chat_if_active(
            90102,
            "plain second turn",
            Some(&router_id),
            gen2,
            None,
        )
        .expect("submit plain turn 2");
    wait_idle(&handle, &router_id, "router turn 2 settled");
    let works_2 = handle.child_works(&router_id);
    assert_eq!(works_2.len(), 2);
    let worker_2 = works_2
        .iter()
        .find(|w| w.work_id != worker_1)
        .expect("worker 2")
        .work_id
        .clone();
    gate.wait_for_key("worker-2-done", Duration::from_secs(15));
    wait_idle(&handle, &worker_2, "worker 2 settled");

    let w2_p = worker2_prompt.lock().unwrap().clone();
    assert!(!w2_p.contains("<skill name=\"alpha\""));
    assert!(!w2_p.contains("authorized_note.txt"));
    let w2_r = worker2_result.lock().unwrap().clone();
    assert!(
        !w2_r.contains("STAGED_PASTE_TOKEN_77")
            && w2_r.contains("path escapes the working directory"),
        "Turn 2 Worker must not inherit Turn 1 staged attachment: {w2_r}"
    );
}

#[test]
fn deferred_draft_and_router_submissions_survive_restart_and_drain_to_worker() {
    use flowy_agent_core::{
        AttachmentReference, PromptSubmission, SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("deferred-submission-restart");
    let data_root = root.join("data");
    let ext_dir = root.join("ext");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&ext_dir).unwrap();

    let draft_file = ext_dir.join("draft_input.txt");
    let router_file = ext_dir.join("router_input.txt");
    std::fs::write(&draft_file, "DRAFT_DEFERRED_CONTENT").unwrap();
    std::fs::write(&router_file, "ROUTER_DEFERRED_CONTENT").unwrap();

    let skill_root = root.join("skills/reviewer");
    std::fs::create_dir_all(&skill_root).unwrap();
    std::fs::write(
        skill_root.join("SKILL.md"),
        "---\nname: reviewer\n---\nReview carefully.",
    )
    .unwrap();
    let skill = InstalledSkill {
        id: parse_skill_id("owner", "reviewer", "1.0.0").unwrap(),
        name: "reviewer".into(),
        description: "Reviewer skill".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: skill_root.clone(),
        skill_path: skill_root.join("SKILL.md"),
        content: "---\nname: reviewer\n---\nReview carefully.".into(),
        auto_invoke: false,
        scripts_enabled: false,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    };

    // Phase 1: Accept both draft and router structured submissions before cloud ready, then restart.
    let (draft_receipt_id, router_id, router_receipt_id) = {
        let handle = AgentHandle::new(data_root.clone());
        let draft_receipt = handle
            .accept_deferred_draft_submission(
                PromptSubmission {
                    text: "draft deferred job".into(),
                    display_text: Some("/reviewer draft deferred job".into()),
                    skills: vec![SkillInvocationRef {
                        skill_id: "owner/reviewer".into(),
                        display_label: "reviewer".into(),
                    }],
                    references: Vec::new(),
                    attachments: vec![AttachmentReference {
                        path: draft_file.clone(),
                        mime: "text/plain".into(),
                        display_name: "draft_input.txt".into(),
                        byte_len: 22,
                        staged: false,
                    }],
                    quote: None,
                },
                SessionOrigin::Home,
                None,
                SessionRole::Router,
            )
            .expect("accept deferred draft submission");
        assert!(draft_receipt.submission.is_some());

        let router_id = handle.create_router_session().expect("create router");
        let router_receipt = handle
            .accept_deferred_router_submission(
                &router_id,
                PromptSubmission {
                    text: "router deferred job".into(),
                    display_text: Some("/reviewer router deferred job".into()),
                    skills: vec![SkillInvocationRef {
                        skill_id: "owner/reviewer".into(),
                        display_label: "reviewer".into(),
                    }],
                    references: Vec::new(),
                    attachments: vec![AttachmentReference {
                        path: router_file.clone(),
                        mime: "text/plain".into(),
                        display_name: "router_input.txt".into(),
                        byte_len: 23,
                        staged: false,
                    }],
                    quote: None,
                },
            )
            .expect("accept deferred router submission");
        assert!(router_receipt.submission.is_some());
        (draft_receipt.id, router_id, router_receipt.id)
    };

    // Phase 2: Reopen fresh AgentHandle after restart and drain both receipts through Router -> Worker.
    let read_results = Arc::new(Mutex::new(Vec::<String>::new()));
    let read_results_c = Arc::clone(&read_results);
    let draft_path_str = draft_file.display().to_string();
    let router_path_str = router_file.display().to_string();
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.contains("draft deferred job") {
                    if req.last_tool_result.is_none() {
                        assert!(
                            req.last_user.contains("<skill name=\"reviewer\"")
                        );
                        return MockReply::ToolCalls(vec![(
                            "c-d1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-read-draft",
                                "mode": "read_only",
                                "request_id": "req-draft-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("draft-dispatched".into());
                }
                if req.last_user.contains("router deferred job") {
                    if req.last_tool_result.is_none() {
                        assert!(
                            req.last_user.contains("<skill name=\"reviewer\"")
                        );
                        return MockReply::ToolCalls(vec![(
                            "c-r1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-read-router",
                                "mode": "read_only",
                                "request_id": "req-router-1"
                            }),
                        )]);
                    }
                    return MockReply::Text("router-dispatched".into());
                }
                return MockReply::Text("ack".into());
            }
            if req.last_user.contains("worker-read-draft") {
                if let Some(res) = &req.last_tool_result {
                    read_results_c.lock().unwrap().push(res.clone());
                    return MockReply::Text("done-draft".into());
                }
                assert!(req.last_user.contains("<skill name=\"reviewer\""));
                return MockReply::ToolCalls(vec![(
                    "tw-d".into(),
                    "read_file".into(),
                    json!({ "path": draft_path_str }),
                )]);
            }
            if req.last_user.contains("worker-read-router") {
                if let Some(res) = &req.last_tool_result {
                    read_results_c.lock().unwrap().push(res.clone());
                    return MockReply::Text("done-router".into());
                }
                assert!(req.last_user.contains("<skill name=\"reviewer\""));
                return MockReply::ToolCalls(vec![(
                    "tw-r".into(),
                    "read_file".into(),
                    json!({ "path": router_path_str }),
                )]);
            }
            MockReply::Text("ok".into())
        }),
    );

    let reopened = AgentHandle::with_config(data_root, server.config());
    reopened.replace_skill_catalog(vec![skill]);

    // Verify both persisted receipts retained `submission` across restart before drain.
    let persisted_draft = reopened
        .receipt_by_id(&draft_receipt_id)
        .expect("draft receipt survived restart");
    assert!(persisted_draft.submission.is_some());
    let persisted_router = reopened
        .receipt_by_id(&router_receipt_id)
        .expect("router receipt survived restart");
    assert!(persisted_router.submission.is_some());
    assert_eq!(
        persisted_router.target_session_id.as_deref(),
        Some(router_id.as_str())
    );

    reopened.set_autonomous_drain(true);
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        let count = read_results.lock().unwrap().len();
        let all_done = reopened.receipt_state(&draft_receipt_id)
            == Some(ReceiptState::Completed)
            && reopened.receipt_state(&router_receipt_id)
                == Some(ReceiptState::Completed);
        if count >= 2 && all_done {
            break;
        }
        thread::sleep(Duration::from_millis(25));
    }

    let results = read_results.lock().unwrap().clone();
    assert!(
        results.iter().any(|r| r.contains("DRAFT_DEFERRED_CONTENT")),
        "deferred draft Worker must read authorized attachment after restart: {results:?}"
    );
    assert!(
        results
            .iter()
            .any(|r| r.contains("ROUTER_DEFERRED_CONTENT")),
        "deferred router Worker must read authorized attachment after restart: {results:?}"
    );
}

#[test]
fn multi_version_skill_catalog_propagates_exact_version_from_router_to_worker()
{
    use flowy_agent_core::{PromptSubmission, SkillInvocationRef};
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("multi-version-skill-propagation");
    let data_root = root.join("data");
    let v1_root = root.join("skills/demo-v1");
    let v2_root = root.join("skills/demo-v2");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&v1_root).unwrap();
    std::fs::create_dir_all(&v2_root).unwrap();
    std::fs::write(
        v1_root.join("SKILL.md"),
        "---\nname: demo\n---\nDEMO_V1_INSTRUCTIONS",
    )
    .unwrap();
    std::fs::write(
        v2_root.join("SKILL.md"),
        "---\nname: demo\n---\nDEMO_V2_INSTRUCTIONS",
    )
    .unwrap();

    let skills = vec![
        InstalledSkill {
            id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
            name: "demo".into(),
            description: "Demo v1".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: v1_root.clone(),
            skill_path: v1_root.join("SKILL.md"),
            content: "---\nname: demo\n---\nDEMO_V1_INSTRUCTIONS".into(),
            auto_invoke: false,
            scripts_enabled: false,
            origin: InstallOrigin::Community,
            latest_version: Some("2.0.0".into()),
        },
        InstalledSkill {
            id: parse_skill_id("owner", "demo", "2.0.0").unwrap(),
            name: "demo".into(),
            description: "Demo v2".into(),
            argument_hint: None,
            user_invocable: true,
            disable_model_invocation: false,
            root: v2_root.clone(),
            skill_path: v2_root.join("SKILL.md"),
            content: "---\nname: demo\n---\nDEMO_V2_INSTRUCTIONS".into(),
            auto_invoke: false,
            scripts_enabled: false,
            origin: InstallOrigin::Community,
            latest_version: Some("2.0.0".into()),
        },
    ];

    let router_prompt = Arc::new(Mutex::new(String::new()));
    let worker_prompt = Arc::new(Mutex::new(String::new()));
    let r_p = Arc::clone(&router_prompt);
    let w_p = Arc::clone(&worker_prompt);

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("run version two") {
                    if req.last_tool_result.is_none() {
                        *r_p.lock().unwrap() = req.last_user.clone();
                        return MockReply::ToolCalls(vec![(
                            "c-v2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-demo-v2",
                                "mode": "read_only",
                                "request_id": "req-demo-v2"
                            }),
                        )]);
                    }
                    return MockReply::Text("dispatched-v2".into());
                }
                return MockReply::Text("router-ack".into());
            }
            if req.last_user.contains("worker-demo-v2") {
                *w_p.lock().unwrap() = req.last_user.clone();
                g.record_arrival("worker-v2-done");
                return MockReply::Text("worker-v2-ok".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root, server.config());
    handle.replace_skill_catalog(skills);
    handle.set_autonomous_drain(true);

    let generation = handle.context_generation();
    let router_id = handle
        .submit_router_submission_if_active(
            92001,
            PromptSubmission {
                text: "run version two".into(),
                display_text: None,
                skills: vec![SkillInvocationRef {
                    skill_id: "owner/demo@2.0.0".into(),
                    display_label: "demo".into(),
                }],
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            None,
            generation,
            None,
        )
        .expect("submit versioned skill");
    wait_idle(&handle, &router_id, "router v2 settled");
    gate.wait_for_key("worker-v2-done", Duration::from_secs(15));
    let worker_id = handle.child_works(&router_id)[0].work_id.clone();
    wait_idle(&handle, &worker_id, "worker v2 settled");

    let rp = router_prompt.lock().unwrap().clone();
    let wp = worker_prompt.lock().unwrap().clone();
    assert!(rp.contains("DEMO_V2_INSTRUCTIONS"));
    assert!(!rp.contains("DEMO_V1_INSTRUCTIONS"));
    assert!(
        wp.contains("DEMO_V2_INSTRUCTIONS"),
        "Worker must resolve exact propagated owner/demo@2.0.0 without ambiguity: {wp}"
    );
    assert!(!wp.contains("DEMO_V1_INSTRUCTIONS"));
}

#[test]
fn busy_router_structured_followups_survive_restart_and_drain_cleanly() {
    use flowy_agent_core::{
        AttachmentReference, PromptSubmission, SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("busy-router-structured-followup");
    let data_root = root.join("data");
    let ext_dir = root.join("external");
    let demo_root = root.join("skills/demo");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&ext_dir).unwrap();
    std::fs::create_dir_all(&demo_root).unwrap();

    let followup_file = ext_dir.join("followup_note.txt");
    std::fs::write(&followup_file, "FOLLOWUP_SECRET_88").unwrap();
    std::fs::write(
        demo_root.join("SKILL.md"),
        "---\nname: demo\n---\nDEMO_FOLLOWUP_BODY",
    )
    .unwrap();
    let demo_skill = InstalledSkill {
        id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
        name: "demo".into(),
        description: "Demo followup skill".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: demo_root.clone(),
        skill_path: demo_root.join("SKILL.md"),
        content: "---\nname: demo\n---\nDEMO_FOLLOWUP_BODY".into(),
        auto_invoke: false,
        scripts_enabled: false,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    };

    let skill_prompt = Arc::new(Mutex::new(String::new()));
    let att_prompt = Arc::new(Mutex::new(String::new()));
    let worker_read = Arc::new(Mutex::new(String::new()));
    let sp_c = Arc::clone(&skill_prompt);
    let ap_c = Arc::clone(&att_prompt);
    let wr_c = Arc::clone(&worker_read);
    let followup_path_str = followup_file.display().to_string();

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("hold-router-busy") {
                    g.enter_and_wait("hold-router-busy");
                    return MockReply::Text("busy-turn-done".into());
                }
                if req.last_user.contains("DEMO_FOLLOWUP_BODY") {
                    *sp_c.lock().unwrap() = req.last_user.clone();
                    g.record_arrival("skill-followup-done");
                    return MockReply::Text("skill-followup-ok".into());
                }
                if req.last_user.contains("followup_note.txt") {
                    if req.last_tool_result.is_none() {
                        *ap_c.lock().unwrap() = req.last_user.clone();
                        return MockReply::ToolCalls(vec![(
                            "c-fu-att".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-read-followup",
                                "mode": "read_only",
                                "request_id": "req-fu-att"
                            }),
                        )]);
                    }
                    return MockReply::Text("att-followup-dispatched".into());
                }
                return MockReply::Text("router-ack".into());
            }
            if req.last_user.contains("worker-read-followup") {
                if let Some(res) = &req.last_tool_result {
                    *wr_c.lock().unwrap() = res.clone();
                    g.record_arrival("att-worker-done");
                    return MockReply::Text("att-worker-ok".into());
                }
                return MockReply::ToolCalls(vec![(
                    "tw-fu".into(),
                    "read_file".into(),
                    json!({ "path": followup_path_str }),
                )]);
            }
            MockReply::Text("ok".into())
        }),
    );

    // Phase 1: hold Turn 1 busy, enqueue skill-only & attachment-only structured follow-ups,
    // then simulate crash/restart BEFORE drain.
    let router_id = {
        let handle =
            AgentHandle::with_config(data_root.clone(), server.config());
        handle.replace_skill_catalog(vec![demo_skill.clone()]);
        let router_id = handle.create_router_session().expect("create router");
        handle
            .submit_router_message(&router_id, 93001, "hold-router-busy")
            .expect("start busy turn");
        gate.wait_for_key("hold-router-busy", Duration::from_secs(10));

        let g1 = handle.context_generation();
        handle
            .submit_router_submission_if_active(
                93002,
                PromptSubmission {
                    text: String::new(),
                    display_text: None,
                    skills: vec![SkillInvocationRef {
                        skill_id: "owner/demo@1.0.0".into(),
                        display_label: "demo".into(),
                    }],
                    references: Vec::new(),
                    attachments: Vec::new(),
                    quote: None,
                },
                Some(&router_id),
                g1,
                None,
            )
            .expect("enqueue skill-only follow-up");

        let g2 = handle.context_generation();
        handle
            .submit_router_submission_if_active(
                93003,
                PromptSubmission {
                    text: String::new(),
                    display_text: None,
                    skills: Vec::new(),
                    references: Vec::new(),
                    attachments: vec![AttachmentReference {
                        path: followup_file,
                        mime: "text/plain".into(),
                        display_name: "followup_note.txt".into(),
                        byte_len: 18,
                        staged: false,
                    }],
                    quote: None,
                },
                Some(&router_id),
                g2,
                None,
            )
            .expect("enqueue attachment-only follow-up");

        let queued = handle.pending_router_followups(&router_id);
        assert_eq!(queued.len(), 2);
        assert_eq!(queued[0].text, "/demo");
        assert!(queued[0].submission.is_some());
        assert_eq!(queued[1].text, "[followup_note.txt]");
        assert!(queued[1].submission.is_some());
        router_id
    };
    gate.release("hold-router-busy");

    // Phase 2: reopen cold handle (empty in-memory state, cloud unready so boot
    // does not drain in echo mode before skills + live server config attach),
    // verify persisted follow-ups survived disk reload, then enable live config.
    let offline_cfg = LlmConfig {
        provider: "flowy".into(),
        api_key: None,
        ..LlmConfig::default()
    };
    let reopened = AgentHandle::with_config(data_root, offline_cfg);
    while reopened.is_initializing() {
        thread::sleep(Duration::from_millis(5));
    }
    let persisted = reopened.pending_router_followups(&router_id);
    assert_eq!(persisted.len(), 2);
    assert!(persisted[0].submission.is_some());
    assert!(persisted[1].submission.is_some());

    reopened.replace_skill_catalog(vec![demo_skill]);
    reopened.set_autonomous_drain(true);
    reopened
        .apply_config(server.config())
        .expect("enable config after restart");

    gate.wait_for_key("skill-followup-done", Duration::from_secs(15));
    gate.wait_for_key("att-worker-done", Duration::from_secs(15));
    wait_until(
        Duration::from_secs(10),
        || {
            reopened.pending_router_followups(&router_id).is_empty()
                && !reopened.session_status(&router_id).is_busy()
        },
        "structured follow-ups drained completely after restart",
    );

    let sp = skill_prompt.lock().unwrap().clone();
    assert!(sp.contains("DEMO_FOLLOWUP_BODY"));
    assert!(
        !sp.ends_with("\n\n/demo"),
        "skill-only follow-up must not leak synthesized text into model prompt: {sp}"
    );
    let lines = reopened.session_lines(&router_id);
    assert!(
        lines.iter().any(
            |l| matches!(l, ChatLine::User { text, .. } if text == "/demo")
        ),
        "skill-only follow-up must render clean `/demo` line: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|l| !matches!(l, ChatLine::User { text, .. } if text.contains("/demo /demo"))),
        "skill-only follow-up must not duplicate badge: {lines:?}"
    );

    let ap = att_prompt.lock().unwrap().clone();
    assert!(
        ap.trim_start().starts_with("[SubmissionContext]"),
        "attachment-only follow-up must not inject filename into user body: {ap}"
    );
    assert!(
        worker_read.lock().unwrap().contains("FOLLOWUP_SECRET_88"),
        "Worker dispatched from restarted attachment-only follow-up must read attachment"
    );
}

#[test]
fn deferred_skill_and_attachment_only_submissions_drain_with_clean_display_and_prompt()
 {
    use flowy_agent_core::{
        AttachmentReference, ContextReference, PromptSubmission,
        SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("deferred-skill-att-ref-clean");
    let data_root = root.join("data");
    let ext_dir = root.join("external");
    let demo_root = root.join("skills/demo");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&ext_dir).unwrap();
    std::fs::create_dir_all(&demo_root).unwrap();

    let att_file = ext_dir.join("deferred_att.txt");
    std::fs::write(&att_file, "DEFERRED_ATT_BODY").unwrap();
    std::fs::write(
        demo_root.join("SKILL.md"),
        "---\nname: demo\n---\nDEMO_DEFERRED_BODY",
    )
    .unwrap();
    let demo_skill = InstalledSkill {
        id: parse_skill_id("owner", "demo", "1.0.0").unwrap(),
        name: "demo".into(),
        description: "Demo deferred skill".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: demo_root.clone(),
        skill_path: demo_root.join("SKILL.md"),
        content: "---\nname: demo\n---\nDEMO_DEFERRED_BODY".into(),
        auto_invoke: false,
        scripts_enabled: false,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    };

    let (router_id, skill_rcpt, att_rcpt, ref_rcpt) = {
        let offline = AgentHandle::new(data_root.clone());
        while offline.is_initializing() {
            thread::sleep(Duration::from_millis(5));
        }
        let router_id = offline.create_router_session().expect("create router");
        let r_skill = offline
            .accept_deferred_router_submission(
                &router_id,
                PromptSubmission {
                    text: String::new(),
                    display_text: None,
                    skills: vec![SkillInvocationRef {
                        skill_id: "owner/demo@1.0.0".into(),
                        display_label: "demo".into(),
                    }],
                    references: Vec::new(),
                    attachments: Vec::new(),
                    quote: None,
                },
            )
            .expect("accept skill-only deferred");
        assert_eq!(r_skill.text, "/demo");

        let r_att = offline
            .accept_deferred_router_submission(
                &router_id,
                PromptSubmission {
                    text: String::new(),
                    display_text: None,
                    skills: Vec::new(),
                    references: Vec::new(),
                    attachments: vec![AttachmentReference {
                        path: att_file,
                        mime: "text/plain".into(),
                        display_name: "deferred_att.txt".into(),
                        byte_len: 17,
                        staged: false,
                    }],
                    quote: None,
                },
            )
            .expect("accept attachment-only deferred");
        assert_eq!(r_att.text, "deferred_att.txt");

        let r_ref = offline
            .accept_deferred_router_submission(
                &router_id,
                PromptSubmission {
                    text: String::new(),
                    display_text: None,
                    skills: Vec::new(),
                    references: vec![ContextReference::ExternalUrl {
                        url: "https://example.com/ref-doc".into(),
                        display_label: Some("RefDoc".into()),
                    }],
                    attachments: Vec::new(),
                    quote: None,
                },
            )
            .expect("accept reference-only deferred");
        assert_eq!(r_ref.text, "@RefDoc");

        (router_id, r_skill.id, r_att.id, r_ref.id)
    };

    let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_c = Arc::clone(&seen_prompts);
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            seen_c.lock().unwrap().push(req.last_user.clone());
            MockReply::Text("ok".into())
        }),
    );

    let offline_cfg = LlmConfig {
        provider: "flowy".into(),
        api_key: None,
        ..LlmConfig::default()
    };
    let reopened = AgentHandle::with_config(data_root, offline_cfg);
    while reopened.is_initializing() {
        thread::sleep(Duration::from_millis(5));
    }
    reopened.replace_skill_catalog(vec![demo_skill]);
    reopened.set_autonomous_drain(true);
    reopened
        .apply_config(server.config())
        .expect("apply config for drain");

    wait_until(
        Duration::from_secs(15),
        || {
            reopened.receipt_state(&skill_rcpt) == Some(ReceiptState::Completed)
                && reopened.receipt_state(&att_rcpt)
                    == Some(ReceiptState::Completed)
                && reopened.receipt_state(&ref_rcpt)
                    == Some(ReceiptState::Completed)
        },
        "all 3 deferred receipts completed",
    );

    let prompts = seen_prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3, "expected 3 drained prompts: {prompts:?}");
    let skill_p = prompts
        .iter()
        .find(|p| p.contains("DEMO_DEFERRED_BODY"))
        .expect("skill-only drained prompt");
    assert!(
        !skill_p.ends_with("\n\n/demo"),
        "deferred skill-only drain must not leak receipt.text into model prompt: {skill_p}"
    );
    let att_p = prompts
        .iter()
        .find(|p| p.contains("deferred_att.txt"))
        .expect("attachment-only drained prompt");
    assert!(
        att_p.trim_start().starts_with("[SubmissionContext]"),
        "deferred attachment-only drain must not leak filename into user body: {att_p}"
    );
    let ref_p = prompts
        .iter()
        .find(|p| p.contains("https://example.com/ref-doc"))
        .expect("reference-only drained prompt");
    assert!(
        ref_p.trim_start().starts_with("[SubmissionContext]"),
        "deferred reference-only drain must not leak `@RefDoc` into user body: {ref_p}"
    );

    let lines = reopened.session_lines(&router_id);
    assert!(
        lines.iter().any(
            |l| matches!(l, ChatLine::User { text, .. } if text == "/demo")
        ),
        "deferred skill-only drain must project `/demo`: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .all(|l| !matches!(l, ChatLine::User { text, .. } if text.contains("/demo /demo"))),
        "deferred skill-only drain must NOT project duplicate `/demo /demo`: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| matches!(l, ChatLine::User { text, .. } if text == "[deferred_att.txt]")),
        "deferred attachment-only drain must project `[deferred_att.txt]`: {lines:?}"
    );
    assert!(
        lines.iter().any(
            |l| matches!(l, ChatLine::User { text, .. } if text == "@RefDoc")
        ),
        "deferred reference-only drain must project `@RefDoc`: {lines:?}"
    );
}

#[cfg(windows)]
#[expect(clippy::expect_used, reason = "integration test helper")]
fn create_router_test_dir_link(
    link: &std::path::Path,
    target: &std::path::Path,
) {
    let status = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.to_string_lossy(),
            &target.to_string_lossy(),
        ])
        .status()
        .expect("invoke cmd mklink /J");
    assert!(status.success(), "mklink /J failed");
}

#[cfg(unix)]
#[expect(clippy::expect_used, reason = "integration test helper")]
fn create_router_test_dir_link(
    link: &std::path::Path,
    target: &std::path::Path,
) {
    std::os::unix::fs::symlink(target, link).expect("create dir symlink");
}
