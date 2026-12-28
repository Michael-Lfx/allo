use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use flowy_agent_core::{
    AcceptanceQueue, SessionOrigin, SessionRecord, SessionRole, TurnState,
    types::CancelToken,
};
use flowy_automation::{
    Access, Action, Automation, AutomationId, CancelToken as AutoCancel, RunId,
    RunOutcome, schedule::TriggerSpec,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::handle::approval_gate::ApprovedToolGrant;
use crate::handle::observer::{
    AutoTitleRequest, generate_title, try_claim_auto_title,
    try_claim_auto_title_in_epoch,
};
use crate::handle::router::DispatchWorkRequest;
use crate::route_identity::{
    CredentialRefVersion, RouteConfirmationToken, ServiceRouteDescriptor,
    SessionRouteStatus,
};

struct CountingLlmServer {
    addr: std::net::SocketAddr,
    requests: Arc<AtomicUsize>,
    shutdown: CancelToken,
}

async fn drain_http_request(socket: &mut tokio::net::TcpStream) -> bool {
    let mut bytes = Vec::new();
    let header_end = loop {
        if let Some(index) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break index + 4;
        }
        if bytes.len() >= 2 * 1024 * 1024 {
            return false;
        }
        let mut chunk = [0_u8; 4096];
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return false,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
        }
    };
    let content_length = std::str::from_utf8(&bytes[..header_end])
        .ok()
        .and_then(|headers| {
            headers.lines().find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
        })
        .unwrap_or(0);
    if content_length >= 2 * 1024 * 1024 {
        return false;
    }
    let expected_total = header_end.saturating_add(content_length);
    while bytes.len() < expected_total {
        let mut chunk = [0_u8; 4096];
        match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return false,
            Ok(n) => bytes.extend_from_slice(&chunk[..n]),
        }
    }
    true
}

impl CountingLlmServer {
    fn start(rt: &tokio::runtime::Handle, reply_text: &'static str) -> Self {
        let requests = Arc::new(AtomicUsize::new(0));
        let shutdown = CancelToken::new();
        let req_count = Arc::clone(&requests);
        let stop = shutdown.clone();
        let addr = rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind counting mock llm server");
            let addr = listener.local_addr().expect("local addr");
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((mut socket, _)) = accepted else {
                                break;
                            };
                            let req_count = Arc::clone(&req_count);
                            tokio::spawn(async move {
                                if !drain_http_request(&mut socket).await {
                                    return;
                                }
                                req_count.fetch_add(1, Ordering::SeqCst);
                                let sse = format!(
                                    "data: {{\"id\":\"req-mock\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"mock-model\",\"choices\":[{{\"index\":0,\"delta\":{{\"role\":\"assistant\",\"content\":\"{reply_text}\"}},\"finish_reason\":null}}]}}\n\n\
                                     data: {{\"id\":\"req-mock\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"mock-model\",\"choices\":[{{\"index\":0,\"delta\":{{}},\"finish_reason\":\"stop\"}}],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":4,\"total_tokens\":14}}}}\n\n\
                                     data: [DONE]\n\n"
                                );
                                let resp = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse}",
                                    sse.len()
                                );
                                let _ = socket.write_all(resp.as_bytes()).await;
                                let _ = socket.flush().await;
                                let _ = socket.shutdown().await;
                            });
                        }
                    }
                }
            });
            addr
        });
        Self {
            addr,
            requests,
            shutdown,
        }
    }

    fn base_url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }
}

impl Drop for CountingLlmServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn route_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowy-agent-route-{tag}-{}-{}",
        std::process::id(),
        next_stamp()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create route test dir");
    dir
}

fn live_config(base_url: String, api_key: &str) -> LlmConfig {
    LlmConfig {
        api_key: Some(api_key.to_owned()),
        base_url,
        model: "mock-model".to_owned(),
        provider: "flowy".to_owned(),
        ..LlmConfig::default()
    }
}

fn cloud_route(
    issuer: &str,
    endpoint: &str,
    subject: Option<&str>,
    billing: &str,
    cred_secret: Option<&str>,
) -> ServiceRouteDescriptor {
    ServiceRouteDescriptor {
        channel: "flowy_cloud".to_owned(),
        issuer: issuer.to_owned(),
        service: "flowy".to_owned(),
        endpoint: endpoint.to_owned(),
        verified_subject: subject.map(str::to_owned),
        billing_identity: billing.to_owned(),
        credential_ref_version: cred_secret
            .and_then(CredentialRefVersion::from_secret),
    }
}

fn wait_until_session_idle(handle: &AgentHandle, session_id: &str) {
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while Instant::now() < deadline {
        let status = handle.session_status(session_id);
        let active = lock(&handle.inner.engine)
            .clone()
            .is_some_and(|e| e.is_active(session_id));
        if !status.is_busy() && !active {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for session {session_id} to settle");
}

#[test]
fn dm07_same_verified_route_skips_reconfirmation_and_persists_across_restart() {
    let root = route_test_dir("dm07-persist");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Ack A");
    let endpoint = server.base_url("/v1");
    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let expected_key = route_a.canonical_route_key().expect("key A");
    handle
        .apply_config_with_route(
            live_config(endpoint, "jwt-a"),
            Some(route_a.clone()),
        )
        .expect("apply route A");

    let sid = handle.create_router_session().expect("create router");
    assert_eq!(
        handle.session_route_status(&sid),
        SessionRouteStatus::NewSession {
            route_key: expected_key.clone()
        }
    );

    handle
        .submit_router_message(&sid, 1, "First question")
        .expect("new session sends on verified route");
    wait_until_session_idle(&handle, &sid);
    assert!(server.request_count() >= 1);

    // Persisted in Engine JSONL, in-memory live state, AND index.json projection.
    assert_eq!(
        handle.session_last_route_key(&sid).as_deref(),
        Some(expected_key.as_str())
    );
    let idx = SessionIndex::load(&root).expect("load index.json");
    let projected = idx
        .sessions
        .iter()
        .find(|row| row.id == sid)
        .expect("session projected in index.json");
    assert_eq!(
        projected.last_route_key.as_deref(),
        Some(expected_key.as_str())
    );

    // Plant an in-memory approval grant, then simulate sign-out -> reopen.
    handle.inner.state.approvals.grant_tool_call(
        &sid,
        ApprovedToolGrant::host("bash".into(), "old-grant-hash".into()),
    );
    assert!(handle.inner.state.approvals.has_grants(&sid));
    let epoch_after_signout =
        handle.prepare_for_service_switch(LlmConfig::default());
    assert!(epoch_after_signout > 1);
    assert!(
        !handle.inner.state.approvals.has_grants(&sid),
        "service switch must clear old in-memory approvals/permits"
    );
    drop(handle);

    // Cold-restart on the same store with the EXACT same verified destination.
    let reopened = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server2 =
        CountingLlmServer::start(&reopened.runtime_handle(), "Ack A2");
    let endpoint2 = server2.base_url("/v1");
    // Re-use exact same canonical endpoint by pointing server2? Wait: port changed,
    // so test both exact same endpoint (in-memory reopen) AND cold-boot projection!
    assert_eq!(
        reopened.session_last_route_key(&sid).as_deref(),
        Some(expected_key.as_str()),
        "cold boot must restore persisted last_route_key from JSONL/index"
    );
    // Pointing at the EXACT same verified route_a skips re-confirmation.
    let _ = reopened.set_service_route(Some(route_a));
    assert_eq!(
        reopened.session_route_status(&sid),
        SessionRouteStatus::Matched {
            route_key: expected_key
        }
    );

    // Even after deleting index.json, JSONL replay restores `last_route_key`.
    drop(reopened);
    let _ = std::fs::remove_file(SessionIndex::path(&root));
    let rebuilt = AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        rebuilt.session_last_route_key(&sid),
        projected.last_route_key,
        "rebuilding from JSONL without index.json must restore last_route_key"
    );
    // Confirming on endpoint2 works when explicitly confirmed and persists new key.
    let route_a2 = cloud_route(
        "https://issuer-a.example.com",
        &endpoint2,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    rebuilt
        .apply_config_with_route(
            live_config(endpoint2, "jwt-a"),
            Some(route_a2),
        )
        .expect("apply route A2");
    assert!(matches!(
        rebuilt.session_route_status(&sid),
        SessionRouteStatus::ConfirmationRequired { .. }
    ));
    drop(rebuilt);
    drop(server2);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm08_route_mismatch_and_unverified_subject_block_all_outbound_requests_until_confirmed()
 {
    let root = route_test_dir("dm08-gate");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Reply");
    let ep_v1 = server.base_url("/v1");
    let ep_v2 = server.base_url("/v2");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &ep_v1,
        Some("uid:101"),
        "flowy_api_key",
        Some("sk-key-one"),
    );
    let key_a = route_a.canonical_route_key().expect("key A");
    handle
        .apply_config_with_route(
            live_config(ep_v1.clone(), "sk-key-one"),
            Some(route_a),
        )
        .expect("apply route A");

    let sid = handle.create_router_session().expect("create router");
    {
        let mut live = lock(&handle.inner.state.live);
        if let Some(sess) = live.get_mut(&sid) {
            sess.titled = true;
            sess.auto_title_pending = false;
        }
    }
    handle
        .submit_router_message(&sid, 10, "Initial message on A")
        .expect("initial message succeeds");
    wait_until_session_idle(&handle, &sid);
    server.requests.store(0, Ordering::SeqCst);

    // 1. Verify ALL change dimensions require explicit confirmation:
    let variants = [
        (
            "account switch",
            cloud_route(
                "https://issuer-a.example.com",
                &ep_v1,
                Some("uid:202"),
                "flowy_api_key",
                Some("sk-key-one"),
            ),
            ep_v1.clone(),
            "sk-key-one",
        ),
        (
            "issuer change",
            cloud_route(
                "https://issuer-b.example.com",
                &ep_v1,
                Some("uid:101"),
                "flowy_api_key",
                Some("sk-key-one"),
            ),
            ep_v1.clone(),
            "sk-key-one",
        ),
        (
            "endpoint change",
            cloud_route(
                "https://issuer-a.example.com",
                &ep_v2,
                Some("uid:101"),
                "flowy_api_key",
                Some("sk-key-one"),
            ),
            ep_v2,
            "sk-key-one",
        ),
        (
            "same-endpoint credential change",
            cloud_route(
                "https://issuer-a.example.com",
                &ep_v1,
                Some("uid:101"),
                "flowy_api_key",
                Some("sk-key-two"),
            ),
            ep_v1.clone(),
            "sk-key-two",
        ),
    ];

    for (label, next_route, ep, key) in variants {
        let next_key =
            next_route.canonical_route_key().expect("valid next key");
        assert_ne!(
            next_key, key_a,
            "{label} must produce a distinct route key"
        );
        handle
            .apply_config_with_route(live_config(ep, key), Some(next_route))
            .expect("apply variant config");
        let expected_epoch = handle.service_epoch();
        assert_eq!(
            handle.session_route_status(&sid),
            SessionRouteStatus::ConfirmationRequired {
                saved_route_key: Some(key_a.clone()),
                confirmation: RouteConfirmationToken {
                    session_id: sid.clone(),
                    current_route_key: next_key,
                    service_epoch: expected_epoch,
                },
            },
            "{label} must require confirmation"
        );
        // User send blocked.
        assert_eq!(
            handle.submit_router_message(&sid, 11, "blocked send"),
            Err("notice.route_confirmation_required"),
            "{label}: user send must be blocked"
        );
        // Background worker dispatch blocked.
        assert_eq!(
            handle.inner.dispatch_work_from_router(
                &sid,
                DispatchWorkRequest {
                    brief: "blocked worker task".into(),
                    ..DispatchWorkRequest::default()
                },
            ),
            Err("notice.route_confirmation_required"),
            "{label}: background dispatch must be blocked"
        );
    }

    // 2. Test sidecar title generation, queued receipt drain, and automation AgentTask
    //    all emit 0 outbound HTTP calls while ConfirmationRequired.
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    match lock(&handle.inner.state.live).get_mut(&sid) {
        Some(sess) => {
            sess.auto_title_pending = true;
            sess.auto_title_in_flight = false;
            sess.auto_title_attempts = 0;
        }
        None => panic!("live session"),
    }
    let epoch_now = handle.service_epoch();
    let title_sig = CancelToken::new();
    assert!(
        try_claim_auto_title_in_epoch(
            &handle.inner,
            &sid,
            &title_sig,
            epoch_now
        )
        .is_none(),
        "try_claim_auto_title_in_epoch must reject unconfirmed session"
    );
    // Even direct invocation of `generate_title` with an already-acquired claim
    // must gate BEFORE making any HTTP request.
    let forced_claim =
        try_claim_auto_title(&handle.inner.state, &sid, &title_sig)
            .expect("raw claim");
    let cfg_now = handle.current_config();
    handle.runtime_handle().block_on(generate_title(
        AutoTitleRequest {
            weak_harness: Arc::downgrade(&handle.inner),
            engine: Arc::clone(&engine),
            state: Arc::clone(&handle.inner.state),
            config: cfg_now,
            signal: title_sig,
            id: sid.clone(),
            prompt: "Blocked title prompt".into(),
            expected_epoch: epoch_now,
        },
        forced_claim,
    ));

    // Pre-existing queued receipt targeting `sid` must be skipped by autonomous drain.
    let queue = AcceptanceQueue::new(root.clone());
    let queued = queue
        .accept_with_target(
            Some(&sid),
            "stale queued task",
            true,
            None,
            None,
            now_ms(),
        )
        .expect("seed queued receipt");
    let ran = handle
        .inner
        .run_accepted_once()
        .expect("run_accepted_once skips blocked receipt");
    assert!(
        ran.is_none(),
        "queued receipt for unconfirmed session must not start"
    );
    let receipt_after = queue.get(&queued.id).unwrap().unwrap();
    assert_eq!(
        receipt_after.attempts, 0,
        "skipping route-blocked receipt must not burn attempts"
    );

    // Automation AgentTask targeting `sid` must report not ready AND block run().
    let automation = Automation {
        owner_key: Some("test-a".into()),
        id: AutomationId::generate(),
        conversation_id: sid.clone(),
        title: "Blocked Auto".into(),
        action: Action::AgentTask {
            prompt: "run report".into(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: 99_999_999,
        },
        access: Access::Read,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        context_scope_json: Some("{\"origin\":{\"kind\":\"home\"}}".to_owned()),
    };
    handle.set_automation_account(Some("test-a".into()));
    let executor = handle.automation_executor();
    assert!(
        !executor.is_ready(&automation),
        "automation AgentTask must not be ready while session route is unconfirmed"
    );
    let auto_report = handle.runtime_handle().block_on(executor.run(
        &automation,
        RunId::generate(),
        AutoCancel::default(),
    ));
    assert!(
        matches!(auto_report.outcome, RunOutcome::Failed(_)),
        "automation AgentTask dispatch must fail closed when route is unconfirmed: {:?}",
        auto_report.outcome
    );

    assert_eq!(
        server.request_count(),
        0,
        "ZERO outbound HTTP requests may be sent across user send, title generation, background dispatch, drain, or automation before confirmation"
    );

    // 3. Legacy session missing `last_route_key` (restored from disk) CANNOT silently continue.
    let legacy_id = "legacy-no-route".to_owned();
    engine
        .insert_session(SessionRecord {
            id: legacy_id.clone(),
            title: "Legacy".into(),
            titled: true,
            updated_at: 100,
            status: TurnState::Completed,
            origin: SessionOrigin::Home,
            role: SessionRole::Router,
            last_route_key: None,
            ..SessionRecord::default()
        })
        .expect("insert legacy session");
    lock(&handle.inner.state.live).insert(
        legacy_id.clone(),
        LiveSessionState {
            projection: ChatProjection::new(),
            title: "Legacy".into(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status: TurnStatus::Completed,
            updated_at: 100,
            turn_started_at: None,
            workspace: None,
            origin: SessionOrigin::Home,
            session_workspace: None,
            heartbeat: None,
            role: SessionRole::Router,
            root_session_id: None,
            access_mode: WorkAccessMode::ReadWrite,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: None,
            last_route_key: None,
            matter_id: None,
            created_in_service_epoch: None,
        },
    );
    assert!(matches!(
        handle.session_route_status(&legacy_id),
        SessionRouteStatus::ConfirmationRequired {
            saved_route_key: None,
            ..
        }
    ));
    assert_eq!(
        handle.submit_router_message(&legacy_id, 12, "legacy send"),
        Err("notice.route_confirmation_required")
    );

    // 4. Empty/unverified subject MUST NEVER match via `None == None`!
    let unverified_route = cloud_route(
        "https://issuer-a.example.com",
        &ep_v1,
        None,
        "flowy_cloud_jwt",
        None,
    );
    handle
        .apply_config_with_route(
            live_config(ep_v1.clone(), "jwt-anon"),
            Some(unverified_route),
        )
        .expect("apply unverified route");
    assert_eq!(
        handle.session_route_status(&legacy_id),
        SessionRouteStatus::DestinationUnverified,
        "legacy session (None) + unverified destination (None) must NEVER match"
    );
    assert_eq!(
        handle.submit_router_message(&legacy_id, 13, "none==none attack"),
        Err("notice.route_identity_unverified")
    );
    let stale_legacy_token = RouteConfirmationToken {
        session_id: legacy_id,
        current_route_key: key_a,
        service_epoch: handle.service_epoch(),
    };
    assert_eq!(
        handle.confirm_session_route(&stale_legacy_token),
        Err("notice.route_identity_unverified"),
        "confirming an unverified destination must fail closed"
    );
    assert_eq!(server.request_count(), 0);

    // 5. Explicit confirmation on a verified route B unlocks subsequent user send
    //    and persists the new `last_route_key`.
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &ep_v1,
        Some("uid:202"),
        "flowy_api_key",
        Some("sk-key-two"),
    );
    let key_b = route_b.canonical_route_key().expect("key B");
    handle
        .apply_config_with_route(
            live_config(ep_v1, "sk-key-two"),
            Some(route_b),
        )
        .expect("apply route B");
    let SessionRouteStatus::ConfirmationRequired {
        confirmation: confirm_b_token,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired on route B");
    };
    assert_eq!(
        handle.confirm_session_route(&confirm_b_token),
        Ok(key_b.clone())
    );
    assert_eq!(
        server.request_count(),
        0,
        "confirming a session route must not auto-fire queued tasks or background requests"
    );
    handle
        .submit_router_message(&sid, 14, "Confirmed continuation on B")
        .expect("confirmed user send succeeds");
    wait_until_session_idle(&handle, &sid);
    assert!(server.request_count() >= 1);
    assert_eq!(
        handle.session_last_route_key(&sid).as_deref(),
        Some(key_b.as_str()),
        "persisted last_route_key must update to route B after confirmed turn"
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm06_a_to_b_to_a_service_epoch_rejects_late_epoch1_callbacks_in_epoch3() {
    let root = route_test_dir("dm06-aba-epoch");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server =
        CountingLlmServer::start(&handle.runtime_handle(), "LateTitle");
    let endpoint = server.base_url("/v1");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:202"),
        "flowy_cloud_jwt",
        None,
    );

    // Epoch 1: Account A
    let epoch_1 = handle.service_epoch();
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-a-1"),
            Some(route_a.clone()),
        )
        .expect("apply A");
    let sid = handle.create_router_session().expect("create router");
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    engine
        .set_session_title(&sid, "Original Title".into(), true)
        .expect("set title");
    match lock(&handle.inner.state.live).get_mut(&sid) {
        Some(sess) => {
            sess.title = "Original Title".into();
            sess.titled = true;
            sess.auto_title_pending = true;
        }
        None => panic!("live"),
    }

    // Epoch 2: Switch to Account B
    let epoch_2 = handle.prepare_for_service_switch(LlmConfig::default());
    assert!(epoch_2 > epoch_1);
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-b"),
            Some(route_b),
        )
        .expect("apply B");

    // Epoch 3: Switch BACK to Account A (`A -> B -> A`)
    let epoch_3 = handle.prepare_for_service_switch(LlmConfig::default());
    assert!(epoch_3 > epoch_2);
    handle
        .apply_config_with_route(
            live_config(endpoint, "jwt-a-3"),
            Some(route_a),
        )
        .expect("apply A again");

    // Local session remains preserved on disk across A -> B -> A.
    assert!(engine.session(&sid).is_some());

    // Re-arm auto_title_pending in epoch 3, then simulate a late epoch-1 title callback.
    match lock(&handle.inner.state.live).get_mut(&sid) {
        Some(sess) => {
            sess.auto_title_pending = true;
            sess.auto_title_in_flight = false;
            sess.auto_title_attempts = 0;
        }
        None => panic!("live"),
    }
    let stale_signal = CancelToken::new();
    assert!(
        try_claim_auto_title_in_epoch(
            &handle.inner,
            &sid,
            &stale_signal,
            epoch_1
        )
        .is_none(),
        "late epoch-1 title claim must be rejected in epoch 3 (A -> B -> A)"
    );
    let forced_claim =
        try_claim_auto_title(&handle.inner.state, &sid, &stale_signal)
            .expect("raw claim");
    let cfg = handle.current_config();
    handle.runtime_handle().block_on(generate_title(
        AutoTitleRequest {
            weak_harness: Arc::downgrade(&handle.inner),
            engine: Arc::clone(&engine),
            state: Arc::clone(&handle.inner.state),
            config: cfg,
            signal: stale_signal,
            id: sid.clone(),
            prompt: "Stale epoch-1 prompt".into(),
            expected_epoch: epoch_1,
        },
        forced_claim,
    ));

    assert_eq!(
        server.request_count(),
        0,
        "late epoch-1 callback must make 0 outbound HTTP calls in epoch 3"
    );
    assert_eq!(
        engine.session(&sid).expect("session").title,
        "Original Title",
        "late epoch-1 callback must not mutate session title in epoch 3"
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn l2_service_switch_clears_durable_followups_and_staged_cards_and_gates_retry_dead_receipt()
 {
    let root = route_test_dir("l2-durable-queues-and-retry-dead");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Reply");
    let endpoint = server.base_url("/v1");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:202"),
        "flowy_cloud_jwt",
        None,
    );

    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-a"),
            Some(route_a.clone()),
        )
        .expect("apply A");
    let sid = handle.create_router_session().expect("create router");
    handle
        .submit_router_message(&sid, 91, "establish route A")
        .expect("submit A");
    wait_until_session_idle(&handle, &sid);

    let engine = lock(&handle.inner.engine).clone().expect("engine");
    engine
        .enqueue_router_followup(
            &sid,
            flowy_agent_core::PendingRouterFollowup {
                submission_id: "sub-followup-a".into(),
                text: "follow up A".into(),
                reply_to_object_id: None,
                created_at_ms: 1,
                submission: None,
                turn_scope: Some(flowy_agent_core::TurnScope::home()),
            },
            16,
        )
        .expect("enqueue durable followup");
    let card = flowy_agent_core::PendingCard::ToolApproval {
        card_id: "card-a-1".into(),
        created_at_ms: 1,
        tool_name: "shell".into(),
        target_summary: "ls".into(),
        args_hash: "hash-a".into(),
        risk_reason: "test".into(),
        command_preview: "ls".into(),
    };
    engine
        .park_pending_card(&sid, card, None)
        .expect("park pending card");
    let staged = engine
        .begin_card_resolution(
            &sid,
            "card-a-1",
            TurnState::Idle,
            None,
            Vec::new(),
        )
        .expect("stage pending card resolution");
    assert!(staged.is_some());
    assert_eq!(engine.pending_router_followups(&sid).len(), 1);
    assert!(
        engine
            .session(&sid)
            .expect("session")
            .pending_card_resolution
            .is_some()
    );

    // 1. Direct verified route switch (A -> B) clears durable follow-ups and
    //    staged card resolutions so confirming B never revives A's staged work.
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-b"),
            Some(route_b),
        )
        .expect("switch to B");
    assert_eq!(
        engine.pending_router_followups(&sid).len(),
        0,
        "route switch must clear durable pending_router_followups"
    );
    let after_switch = engine.session(&sid).expect("session after switch");
    assert!(
        after_switch.pending_card_resolution.is_none()
            && after_switch.pending_card_resolutions.is_empty(),
        "route switch must clear durable pending_card_resolution(s)"
    );

    // 2. Dead receipt bound to unconfirmed session `sid` MUST be rejected by
    //    `CardAction::RetryDeadReceipt` (`SafeRetry`) before confirmation.
    let queue = AcceptanceQueue::new(root.clone());
    let dead_rcpt = queue
        .accept(Some(&sid), "dead prompt from A", 10)
        .expect("accept dead");
    let _ = queue
        .take(&dead_rcpt.id, "att-dead", 11, 5_000)
        .expect("take");
    assert!(
        queue
            .give_up(&dead_rcpt.id, "att-dead", 12)
            .expect("give up")
    );
    assert_eq!(
        handle.apply_card_action(crate::CardAction::RetryDeadReceipt {
            receipt_id: dead_rcpt.id,
        }),
        Err("notice.route_confirmation_required"),
        "RetryDeadReceipt must block unconfirmed sessions before requeuing"
    );
    assert_eq!(
        queue.pending().expect("pending").len(),
        0,
        "rejected RetryDeadReceipt must not enqueue a replacement receipt"
    );

    // 3. Re-stage under B after explicit confirm, then verify `prepare_for_service_switch`
    //    clears durable queues AND unbound `RetryDeadReceipt` blocks when unverified.
    let SessionRouteStatus::ConfirmationRequired {
        confirmation: confirm_b_token,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired before confirming B");
    };
    handle
        .confirm_session_route(&confirm_b_token)
        .expect("confirm B");
    engine
        .enqueue_router_followup(
            &sid,
            flowy_agent_core::PendingRouterFollowup {
                submission_id: "sub-followup-b".into(),
                text: "follow up B".into(),
                reply_to_object_id: None,
                created_at_ms: 2,
                submission: None,
                turn_scope: Some(flowy_agent_core::TurnScope::home()),
            },
            16,
        )
        .expect("enqueue B followup");
    let _ = handle.prepare_for_service_switch(LlmConfig::default());
    assert_eq!(engine.pending_router_followups(&sid).len(), 0);

    let unbound_dead = queue
        .accept(None, "unbound dead prompt", 20)
        .expect("accept unbound dead");
    let _ = queue
        .take(&unbound_dead.id, "att-u", 21, 5_000)
        .expect("take unbound");
    assert!(
        queue
            .give_up(&unbound_dead.id, "att-u", 22)
            .expect("give up unbound")
    );
    assert_eq!(
        handle.apply_card_action(crate::CardAction::RetryDeadReceipt {
            receipt_id: unbound_dead.id,
        }),
        Err("notice.route_identity_unverified"),
        "unbound RetryDeadReceipt must block when active destination is unverified"
    );

    // Re-signing back into A (`A -> B -> A`) sees 0 revived follow-ups.
    handle
        .apply_config_with_route(
            live_config(endpoint, "jwt-a-2"),
            Some(route_a),
        )
        .expect("apply A again");
    assert_eq!(engine.pending_router_followups(&sid).len(), 0);

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn l2_epoch_change_drains_active_claims_heartbeats_and_fences_ui_observer_and_title_claim()
 {
    use flowy_agent_core::TurnObserver as _;

    let root = route_test_dir("l2-observer-and-claim-epoch");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let route_a = cloud_route(
        "https://issuer-a.example.com",
        "https://api.example.com/v1",
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let _ = handle.set_service_route(Some(route_a));
    let sid = handle.create_router_session().expect("create router");
    let epoch_1 = handle.service_epoch();

    // 1. UiObserver drops late callbacks from a superseded epoch.
    lock(&handle.inner.state.active_turn_service_epochs)
        .insert(sid.clone(), epoch_1);
    let _ = handle.prepare_for_service_switch(LlmConfig::default());
    let _ = handle.drain_updates();
    let lines_before = handle.session_lines(&sid).len();
    let observer = crate::handle::observer::UiObserver {
        state: Arc::clone(&handle.inner.state),
    };
    observer.text(&sid, "stale delta from epoch 1");
    observer.tool_end(&sid, "call-1", "read_file", "ok", false);
    observer.finished(&sid, flowy_agent_core::LoopOutcome::Completed);
    observer
        .stop_settled(&sid, &flowy_agent_core::StopHandoffManifest::default());
    let updates_after = handle.drain_updates();
    assert_eq!(
        handle.session_lines(&sid).len(),
        lines_before,
        "UiObserver must drop stale-epoch text/status callbacks"
    );
    assert!(
        !updates_after.iter().any(|u| matches!(
            u,
            crate::AgentUpdate::SessionResultSettled { .. }
        )),
        "UiObserver must not emit SessionResultSettled for a superseded epoch"
    );

    // 2. Late epoch-1 `generate_title` disarms its claim on epoch mismatch so
    //    it never clobbers a newer epoch's `auto_title_in_flight = true`.
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    match lock(&handle.inner.state.live).get_mut(&sid) {
        Some(sess) => {
            sess.auto_title_pending = true;
            sess.auto_title_in_flight = false;
            sess.auto_title_attempts = 0;
        }
        None => panic!("live"),
    }
    let sig = CancelToken::new();
    let stale_claim =
        try_claim_auto_title(&handle.inner.state, &sid, &sig).expect("claim");
    match lock(&handle.inner.state.live).get_mut(&sid) {
        Some(sess) => sess.auto_title_in_flight = true,
        None => panic!("live"),
    }
    let cfg = handle.current_config();
    handle.runtime_handle().block_on(generate_title(
        AutoTitleRequest {
            weak_harness: Arc::downgrade(&handle.inner),
            engine: Arc::clone(&engine),
            state: Arc::clone(&handle.inner.state),
            config: cfg,
            signal: sig,
            id: sid.clone(),
            prompt: "stale".into(),
            expected_epoch: epoch_1,
        },
        stale_claim,
    ));
    assert!(
        lock(&handle.inner.state.live)
            .get(&sid)
            .expect("live")
            .auto_title_in_flight,
        "stale-epoch generate_title must disarm its claim and not clobber a newer epoch's auto_title_in_flight"
    );

    // 3. `turn_settlement` `epoch_changed` path cancels orphaned `active_claims`
    //    heartbeats and marks the receipt cancelled in `AcceptanceQueue`.
    let queue = AcceptanceQueue::new(root.clone());
    let rcpt = queue.accept(Some(&sid), "hb test", 1).expect("accept");
    let _ = queue.take(&rcpt.id, "att-hb", 2, 5_000).expect("take");
    let hb_cancel = CancelToken::new();
    lock(&handle.inner.state.active_claims).insert(
        rcpt.id.clone(),
        crate::handle::AcceptedClaim {
            receipt_id: rcpt.id.clone(),
            attempt_id: "att-hb".into(),
            session_id: sid.clone(),
            submission_id: "sub-hb".into(),
            attempts: 1,
            expected_task_version: None,
            expected_deliverables: Vec::new(),
            expected_write_paths: Vec::new(),
            dependency_context: None,
            attribution: flowy_agent_core::SubmissionAttribution::default(),
            structured_submission: None,
            heartbeat_cancel: hb_cancel.clone(),
        },
    );
    let turn_fut = async {
        Ok::<flowy_agent_core::LoopOutcome, flowy_agent_core::RunError>(
            flowy_agent_core::LoopOutcome::Aborted,
        )
    };
    let current_cfg = handle.current_config();
    crate::handle::submit::turn_settlement::spawn_turn_settlement(
        &handle.runtime_handle(),
        turn_fut,
        crate::handle::submit::turn_settlement::TurnSettlementSpec {
            state: Arc::clone(&handle.inner.state),
            weak_harness: Arc::downgrade(&handle.inner),
            engine,
            config: current_cfg,
            id: sid,
            turn_generation: 1,
            submit_service_epoch: epoch_1,
            turn_done_signal: None,
            prompt: flowy_agent_core::PromptTurn::plain("hb test"),
            completed_submission: None,
            pool_task_id: String::new(),
            cwd: root.clone(),
            dependency_staging_output: None,
            staged_intents_for_turn: None,
            expected_write_paths_for_post: Vec::new(),
            session_role: SessionRole::Router,
            core_access_mode: flowy_agent_core::WorkAccessMode::ReadOnly,
            origin_message_id_for_post: None,
            session_root_id: None,
            dep_ctx_for_post: None,
            is_router_announcement: false,
            workspace_lease: None,
            work_slot_lease: None,
            direct_business_write: None,
            title_signal: None,
            title_prompt: String::new(),
        },
    );
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(5));
    while Instant::now() < deadline {
        let receipt_cancelled = queue
            .get(&rcpt.id)
            .ok()
            .flatten()
            .is_some_and(|r| r.cancelled);
        if hb_cancel.is_cancelled() && receipt_cancelled {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        hb_cancel.is_cancelled(),
        "epoch_changed turn settlement must cancel orphaned active_claims heartbeat"
    );
    assert!(
        queue
            .get(&rcpt.id)
            .expect("get receipt")
            .expect("receipt exists")
            .cancelled,
        "epoch_changed turn settlement must cancel orphaned receipt in AcceptanceQueue"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn l2_failed_start_preserves_last_route_key_and_bounded_queue_releases_without_burning_attempts()
 {
    let root = route_test_dir("l2-toctou-and-bounded-queue");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Reply");
    let endpoint = server.base_url("/v1");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:202"),
        "flowy_cloud_jwt",
        None,
    );
    let key_a = route_a.canonical_route_key().expect("key A");

    // 1. Unbound `accept_deferred` fails closed when unverified; explicit
    //    `accept_cold_start_draft_submission` queues durably and stays unclaimed
    //    until a verified route is applied.
    let _ = handle.set_service_route(None);
    assert_eq!(
        handle.accept_deferred("blocked unbound offline"),
        Err("notice.route_identity_unverified")
    );
    let cold_rcpt = handle
        .accept_cold_start_draft_submission(
            flowy_agent_core::PromptSubmission {
                text: "cold start draft".into(),
                ..flowy_agent_core::PromptSubmission::default()
            },
            SessionOrigin::Home,
            None,
            SessionRole::Router,
        )
        .expect("cold-start draft accepted");
    assert!(
        handle
            .run_accepted_once()
            .expect("run_accepted_once")
            .is_none(),
        "unverified cold-start draft must not be claimed or started"
    );
    let queue = AcceptanceQueue::new(root.clone());
    let cold_after = queue
        .get(&cold_rcpt.id)
        .expect("get")
        .expect("cold receipt");
    assert!(!cold_after.dead && !cold_after.cancelled);
    assert!(queue.cancel(&cold_rcpt.id, 10).expect("cancel"));

    // 2. Establish `sid` on route A -> switch to B -> verify gated receipt
    //    releases without dying -> confirm B -> force `RunError::Busy` start
    //    failure -> verify `last_route_key` stays `key_a`!
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-a"),
            Some(route_a),
        )
        .expect("apply A");
    let sid = handle.create_router_session().expect("create router");
    handle
        .submit_router_message(&sid, 101, "persist route A")
        .expect("submit A");
    wait_until_session_idle(&handle, &sid);
    assert_eq!(
        handle.session_last_route_key(&sid).as_deref(),
        Some(key_a.as_str())
    );

    handle
        .apply_config_with_route(live_config(endpoint, "jwt-b"), Some(route_b))
        .expect("apply B");
    let gated_rcpt = queue
        .accept(Some(&sid), "gated on B", 20)
        .expect("raw queue accept");
    assert!(
        handle.run_accepted_once().expect("run gated").is_none(),
        "unconfirmed receipt must not run"
    );
    let gated_after = queue
        .get(&gated_rcpt.id)
        .expect("get gated")
        .expect("gated exists");
    assert!(
        !gated_after.dead && !gated_after.cancelled,
        "route-gated receipt must release without dying"
    );
    assert!(queue.cancel(&gated_rcpt.id, 21).expect("cancel gated"));

    let SessionRouteStatus::ConfirmationRequired {
        confirmation: confirm_b_token,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired on B");
    };
    handle
        .confirm_session_route(&confirm_b_token)
        .expect("confirm B");
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    // Holding the unpolled `BoxFuture` from `engine.start_with_config` keeps
    // the `RunFence` ticket active, forcing a subsequent submit to fail with
    // `RunError::Busy` before mutating `last_route_key`.
    let blocker_turn = engine
        .start_with_config(
            sid.clone(),
            flowy_agent_core::PromptTurn::plain("hold busy"),
            engine_config(&handle.current_config(), &root, &root),
            Some(flowy_agent_core::echo_stream_fn("hold".into())),
            None,
        )
        .expect("start busy blocker");
    let err = handle.inner.submit_message_targeted(
        Some(&sid),
        "fails busy under B",
        Some(102),
        None,
        None,
        Some(crate::handle::ResumedSubmission {
            bypass_busy_queue: true,
            ..crate::handle::ResumedSubmission::default()
        }),
    );
    assert_eq!(err, Err("notice.agent_busy"));
    assert_eq!(
        handle.session_last_route_key(&sid).as_deref(),
        Some(key_a.as_str()),
        "failed engine.start_with_config must NOT overwrite persisted last_route_key"
    );
    drop(blocker_turn);

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn l2_automation_deliver_drops_confirm_and_delivery_after_epoch_switch() {
    let root = route_test_dir("l2-automation-deliver-epoch");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    handle.set_autonomous_drain(true);
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Report");
    let endpoint = server.base_url("/v1");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    handle
        .apply_config_with_route(live_config(endpoint, "jwt-a"), Some(route_a))
        .expect("apply A");
    let sid = handle.create_router_session().expect("create router");
    handle.set_automation_account(Some("test-a".into()));
    let executor = handle.automation_executor();
    let auto = Automation {
        owner_key: Some("test-a".into()),
        id: AutomationId::generate(),
        conversation_id: sid.clone(),
        title: "Epoch fenced task".into(),
        action: Action::AgentTask {
            prompt: "Run report".into(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: 99_999_999,
        },
        access: Access::Read,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: 1,
        updated_at_ms: 1,
        context_scope_json: Some("{\"origin\":{\"kind\":\"home\"}}".to_owned()),
    };
    let cancel = AutoCancel::default();
    let run_id = RunId::generate();
    let report = handle
        .runtime_handle()
        .block_on(executor.run(&auto, run_id, cancel));
    assert_eq!(report.outcome, RunOutcome::Succeeded);

    let _ = handle.prepare_for_service_switch(LlmConfig::default());
    let lines_before = handle.session_lines(&sid).len();
    let mut finished_run = flowy_automation::Run::started(auto.id, 100);
    finished_run.id = run_id;
    finished_run.status = flowy_automation::RunStatus::Succeeded;
    finished_run.output = Some("stale epoch 1 automation output".into());
    finished_run.finished_at_ms = Some(200);

    let delivered = handle
        .runtime_handle()
        .block_on(executor.deliver(&auto, &finished_run));
    assert!(
        !delivered,
        "AgentRunExecutor::deliver must drop delivery after service epoch switch"
    );
    assert_eq!(
        handle.session_lines(&sid).len(),
        lines_before,
        "dropped stale-epoch delivery must not append to conversation lines"
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn codex_r2_failed_apply_config_with_route_preserves_old_config_and_route_and_retry_drains_once()
 {
    let root = route_test_dir("codex-r2-atomic-config-route");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    handle.set_autonomous_drain(true);
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Ack");
    let ep_v1 = server.base_url("/v1");
    let ep_v2 = server.base_url("/v2");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &ep_v1,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &ep_v2,
        Some("uid:202"),
        "flowy_cloud_jwt",
        None,
    );
    let key_a = route_a.canonical_route_key().expect("key A");
    let key_b = route_b.canonical_route_key().expect("key B");

    handle
        .apply_config_with_route(
            live_config(ep_v1.clone(), "jwt-a"),
            Some(route_a.clone()),
        )
        .expect("initial apply route A");
    let sid = handle.create_router_session().expect("create router");
    {
        let mut live = lock(&handle.inner.state.live);
        if let Some(sess) = live.get_mut(&sid) {
            sess.titled = true;
            sess.auto_title_pending = false;
        }
    }
    handle
        .submit_router_message(&sid, 201, "Establish route A")
        .expect("submit on A");
    wait_until_session_idle(&handle, &sid);
    assert_eq!(
        handle.session_route_status(&sid),
        SessionRouteStatus::Matched {
            route_key: key_a.clone(),
        }
    );

    // Plant an approval grant and record baseline epoch/requests.
    handle.inner.state.approvals.grant_tool_call(
        &sid,
        ApprovedToolGrant::host("bash".into(), "grant-a".into()),
    );
    server.requests.store(0, Ordering::SeqCst);
    let epoch_before = handle.service_epoch();

    // 1. Storage load failure (`load_failed == true`) MUST fail BEFORE publishing
    //    route B, leaving old config A, old route A, service_epoch, and grants intact.
    *lock(&handle.inner.state.load_failed) = true;
    let err = handle.apply_config_with_route(
        live_config(ep_v2.clone(), "jwt-b"),
        Some(route_b.clone()),
    );
    assert_eq!(err, Err("notice.session_storage_failed"));
    assert_eq!(handle.current_config().base_url, ep_v1);
    assert_eq!(handle.current_config().api_key.as_deref(), Some("jwt-a"));
    assert_eq!(
        handle.session_route_status(&sid),
        SessionRouteStatus::Matched {
            route_key: key_a.clone(),
        },
        "failed apply_config_with_route must NOT leave new route B with old config A"
    );
    assert_eq!(
        handle.service_epoch(),
        epoch_before,
        "failed apply_config_with_route must NOT advance service_epoch"
    );
    assert!(
        handle.inner.state.approvals.has_grants(&sid),
        "failed apply_config_with_route must NOT wipe active route state"
    );
    assert_eq!(server.request_count(), 0);
    *lock(&handle.inner.state.load_failed) = false;

    // 2. Missing engine (`engine == None`) MUST also fail BEFORE publish and
    //    MUST NOT schedule background drain; subsequent retry after engine
    //    restoration drains the queued receipt EXACTLY ONCE.
    let saved_engine = lock(&handle.inner.engine).take();
    assert!(saved_engine.is_some());
    let queue = AcceptanceQueue::new(root.clone());
    let queued = queue
        .accept(Some(&sid), "Queued work on route A", now_ms())
        .expect("accept queued prompt");

    assert_eq!(
        handle.apply_config_with_route(
            live_config(ep_v2.clone(), "jwt-b"),
            Some(route_b.clone()),
        ),
        Err("notice.agent_failed")
    );
    assert_eq!(handle.current_config().base_url, ep_v1);
    assert_eq!(handle.current_config().api_key.as_deref(), Some("jwt-a"));
    assert_eq!(
        handle.session_route_status(&sid),
        SessionRouteStatus::Matched {
            route_key: key_a.clone(),
        }
    );
    assert_eq!(handle.service_epoch(), epoch_before);
    assert_eq!(server.request_count(), 0);

    // Retry on route A while still missing engine also fails without scheduling.
    assert_eq!(
        handle.apply_config_with_route(
            live_config(ep_v1.clone(), "jwt-a"),
            Some(route_a.clone()),
        ),
        Err("notice.agent_failed")
    );
    let receipt_before_retry = queue.get(&queued.id).unwrap().unwrap();
    assert!(receipt_before_retry.taken_at_ms.is_none());
    assert_eq!(receipt_before_retry.attempts, 0);
    assert_eq!(server.request_count(), 0);

    // Restore engine and retry route A -> succeeds and drains queued work ONCE.
    *lock(&handle.inner.engine) = saved_engine;
    handle
        .apply_config_with_route(live_config(ep_v1, "jwt-a"), Some(route_a))
        .expect("retry apply route A succeeds");
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(10));
    while Instant::now() < deadline {
        if queue
            .get(&queued.id)
            .ok()
            .flatten()
            .is_some_and(|r| r.completed_at_ms.is_some())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    wait_until_session_idle(&handle, &sid);
    // Allow brief settle window to verify no duplicate background execution fires.
    std::thread::sleep(Duration::from_millis(120));
    assert!(
        queue
            .get(&queued.id)
            .unwrap()
            .unwrap()
            .completed_at_ms
            .is_some(),
        "retry must drain queued receipt to completion"
    );
    assert_eq!(
        server.request_count(),
        1,
        "failed install + successful retry must execute queued background work exactly once"
    );

    // Subsequent switch to route B atomically publishes BOTH config B and route B.
    handle
        .apply_config_with_route(
            live_config(ep_v2.clone(), "jwt-b"),
            Some(route_b),
        )
        .expect("switch to route B succeeds");
    assert_eq!(handle.current_config().base_url, ep_v2);
    assert_eq!(handle.current_config().api_key.as_deref(), Some("jwt-b"));
    let epoch_after_b = handle.service_epoch();
    assert!(epoch_after_b > epoch_before);
    assert_eq!(
        handle.session_route_status(&sid),
        SessionRouteStatus::ConfirmationRequired {
            saved_route_key: Some(key_a),
            confirmation: RouteConfirmationToken {
                session_id: sid,
                current_route_key: key_b,
                service_epoch: epoch_after_b,
            },
        }
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn codex_r1_confirm_session_route_enforces_exact_snapshot_and_rejects_stale_transitions()
 {
    let root = route_test_dir("codex-r1-snapshot-confirm");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let server = CountingLlmServer::start(&handle.runtime_handle(), "Ack");
    let endpoint = server.base_url("/v1");

    let route_a = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:101"),
        "flowy_cloud_jwt",
        None,
    );
    let route_b = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:202"),
        "flowy_cloud_jwt",
        None,
    );
    let route_c = cloud_route(
        "https://issuer-a.example.com",
        &endpoint,
        Some("uid:303"),
        "flowy_cloud_jwt",
        None,
    );
    let key_b = route_b.canonical_route_key().expect("key B");
    let key_c = route_c.canonical_route_key().expect("key C");

    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-a"),
            Some(route_a.clone()),
        )
        .expect("apply A");
    let sid = handle.create_router_session().expect("create router");
    {
        let mut live = lock(&handle.inner.state.live);
        if let Some(sess) = live.get_mut(&sid) {
            sess.titled = true;
            sess.auto_title_pending = false;
        }
    }
    handle
        .submit_router_message(&sid, 301, "Establish route A")
        .expect("submit A");
    wait_until_session_idle(&handle, &sid);
    server.requests.store(0, Ordering::SeqCst);

    // Switch A -> B and capture snapshot token for B in epoch E.
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-b"),
            Some(route_b.clone()),
        )
        .expect("apply B");
    let SessionRouteStatus::ConfirmationRequired {
        confirmation: token_b_old,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired on route B");
    };
    assert_eq!(token_b_old.session_id, sid);
    assert_eq!(token_b_old.current_route_key, key_b);
    let epoch_b_old = token_b_old.service_epoch;

    // 1. B -> C: stale token for B MUST be rejected and NOT confirm C.
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-c"),
            Some(route_c),
        )
        .expect("apply C");
    assert_eq!(
        handle.confirm_session_route(&token_b_old),
        Err("notice.route_confirmation_required")
    );
    assert!(matches!(
        handle.session_route_status(&sid),
        SessionRouteStatus::ConfirmationRequired {
            confirmation: RouteConfirmationToken {
                ref current_route_key,
                ..
            },
            ..
        } if current_route_key == &key_c
    ));
    assert_eq!(
        handle.submit_router_message(&sid, 302, "blocked on C"),
        Err("notice.route_confirmation_required")
    );

    // 2. B -> C -> B: same route key B in a newer epoch MUST reject stale epoch token.
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-b-2"),
            Some(route_b.clone()),
        )
        .expect("apply B again");
    let SessionRouteStatus::ConfirmationRequired {
        confirmation: token_b_new,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired on B in new epoch");
    };
    assert_eq!(token_b_new.current_route_key, key_b);
    assert!(
        token_b_new.service_epoch > epoch_b_old,
        "B -> C -> B must strictly advance service_epoch"
    );
    assert_eq!(
        handle.confirm_session_route(&token_b_old),
        Err("notice.route_confirmation_required")
    );
    assert!(matches!(
        handle.session_route_status(&sid),
        SessionRouteStatus::ConfirmationRequired { .. }
    ));

    // 3. B -> A (Matched, no longer needs confirmation): stale token rejected
    //    without writing any confirmation entry.
    handle
        .apply_config_with_route(
            live_config(endpoint.clone(), "jwt-a-2"),
            Some(route_a),
        )
        .expect("return to A");
    assert!(matches!(
        handle.session_route_status(&sid),
        SessionRouteStatus::Matched { .. }
    ));
    assert_eq!(
        handle.confirm_session_route(&token_b_new),
        Err("notice.route_confirmation_required")
    );
    assert!(
        lock(&handle.inner.state.confirmed_session_routes).is_empty(),
        "stale confirm on Matched session must NOT insert confirmation"
    );

    // 4. Nonexistent session token rejected cleanly.
    handle
        .apply_config_with_route(
            live_config(endpoint, "jwt-b-3"),
            Some(route_b),
        )
        .expect("switch to B third time");
    let SessionRouteStatus::ConfirmationRequired {
        confirmation: token_b_final,
        ..
    } = handle.session_route_status(&sid)
    else {
        panic!("expected ConfirmationRequired on B third time");
    };
    let bogus_session_token = RouteConfirmationToken {
        session_id: "nonexistent-session".into(),
        ..token_b_final.clone()
    };
    assert_eq!(
        handle.confirm_session_route(&bogus_session_token),
        Err("notice.agent_failed")
    );

    // 5. Valid fresh snapshot succeeds without auto-sending, and re-confirming
    //    an already-Confirmed session is rejected (still-needs-confirmation check).
    assert_eq!(handle.confirm_session_route(&token_b_final), Ok(key_b));
    assert_eq!(server.request_count(), 0);
    assert_eq!(
        handle.confirm_session_route(&token_b_final),
        Err("notice.route_confirmation_required")
    );

    drop(handle);
    drop(server);
    let _ = std::fs::remove_dir_all(&root);
}
