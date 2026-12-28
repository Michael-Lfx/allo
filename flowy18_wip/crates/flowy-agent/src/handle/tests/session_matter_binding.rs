use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use flowy_agent_core::{
    AcceptanceQueue, PromptSubmission, SessionOrigin, SessionRole,
    types::CancelToken,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;
use crate::handle::observer::{
    AutoTitleRequest, generate_title, try_claim_auto_title,
};
use crate::handle::router::DispatchWorkRequest;
use crate::route_identity::ServiceRouteDescriptor;
use flowy_memory::{
    CreateItemInput, CreateSubjectInput, DialogueScope, MemoryCategory,
    MemoryService, PreviewItemStatus, PreviewSelectionRef, SELF_SUBJECT_ID,
    SubjectKind,
};

struct CapturingLlmServer {
    addr: std::net::SocketAddr,
    requests: Arc<Mutex<Vec<String>>>,
    shutdown: CancelToken,
}

async fn drain_http_request(
    socket: &mut tokio::net::TcpStream,
) -> Option<String> {
    const MAX_BYTES: usize = 2 * 1024 * 1024;
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_length: usize = 0;

    while buf.len() < MAX_BYTES {
        let n = match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let end = pos + 4;
            header_end = Some(end);
            let headers = String::from_utf8_lossy(&buf[..pos]);
            for line in headers.lines() {
                if let Some((name, value)) = line.split_once(':')
                    && name.trim().eq_ignore_ascii_case("content-length")
                    && let Ok(parsed) = value.trim().parse::<usize>()
                {
                    content_length = parsed;
                }
            }
        }
        if let Some(end) = header_end
            && buf.len() >= end.saturating_add(content_length)
        {
            return Some(String::from_utf8_lossy(&buf).into_owned());
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

impl CapturingLlmServer {
    fn start(rt: &tokio::runtime::Handle, reply_text: &'static str) -> Self {
        let requests = Arc::new(Mutex::new(Vec::new()));
        let shutdown = CancelToken::new();
        let captured = Arc::clone(&requests);
        let stop = shutdown.clone();
        let addr = rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind capturing mock llm server");
            let addr = listener.local_addr().expect("local addr");
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        () = stop.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((mut socket, _)) = accepted else {
                                break;
                            };
                            let captured_conn = Arc::clone(&captured);
                            tokio::spawn(async move {
                                let Some(raw) = drain_http_request(&mut socket).await else {
                                    return;
                                };
                                lock(&captured_conn).push(raw);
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

    fn captured(&self) -> Vec<String> {
        lock(&self.requests).clone()
    }
}

impl Drop for CapturingLlmServer {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

fn matter_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowy-agent-matter-{tag}-{}-{}",
        std::process::id(),
        next_stamp()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create matter test dir");
    super::prepare_installed_bundles(&dir);
    dir
}

fn wait_until_idle(handle: &AgentHandle, session_id: &str) {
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

fn collect_all_files_text(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if flowy_core::fs::is_dir(&path) {
            out.extend(collect_all_files_text(&path));
        } else if let Ok(bytes) = std::fs::read(&path) {
            out.push((path, bytes));
        }
    }
    out
}

fn assert_no_canary_in_bytes(haystack: &[u8], label: &str, canaries: &[&str]) {
    let text = String::from_utf8_lossy(haystack);
    for canary in canaries {
        assert!(
            !text.contains(canary),
            "DM-16 canary `{canary}` leaked into {label}"
        );
    }
}

#[test]
fn matter_id_persists_across_write_reopen_jsonl_replay_and_cold_index_rebuild()
{
    let root = matter_test_dir("four-path");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();

    let matter_a = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Alpha Acquisition".into(),
            contact_org: None,
        }))
        .expect("create matter A");
    let matter_b = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Beta Audit".into(),
            contact_org: None,
        }))
        .expect("create matter B");

    let sid = handle.create_router_session().expect("create router");
    assert_eq!(handle.session_matter_id(&sid), None);

    // 1. Normal write
    let bound = rt
        .block_on(handle.bind_session_matter(
            &memory,
            &sid,
            Some(matter_a.id.clone()),
        ))
        .expect("bind matter A");
    assert_eq!(
        bound.as_ref().map(|s| s.id.as_str()),
        Some(matter_a.id.as_str())
    );
    assert_eq!(
        handle.session_matter_id(&sid).as_deref(),
        Some(matter_a.id.as_str())
    );
    let idx = SessionIndex::load(&root).expect("load index.json");
    let row = idx.sessions.iter().find(|r| r.id == sid).expect("row");
    assert_eq!(
        row.matter_id.as_deref(),
        Some(matter_a.id.as_str()),
        "persisted index.json must carry non-empty matter_id"
    );
    drop(handle);

    // 2. Normal reopen (index + engine JSONL)
    let reopened = AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        reopened.session_matter_id(&sid).as_deref(),
        Some(matter_a.id.as_str()),
        "reopen must restore persisted matter_id"
    );

    // Update to Matter B via MetadataPatch
    rt.block_on(reopened.bind_session_matter(
        &memory,
        &sid,
        Some(matter_b.id.clone()),
    ))
    .expect("bind matter B");
    assert_eq!(
        reopened.session_matter_id(&sid).as_deref(),
        Some(matter_b.id.as_str())
    );

    // 3. History replay when index.json is stale (points to Matter A)
    let mut stale_idx = SessionIndex::load(&root).expect("load stale index");
    stale_idx
        .sessions
        .iter_mut()
        .find(|r| r.id == sid)
        .unwrap()
        .matter_id = Some(matter_a.id);
    stale_idx.save(&root).expect("save stale index");
    drop(reopened);

    let replayed = AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        replayed.session_matter_id(&sid).as_deref(),
        Some(matter_b.id.as_str()),
        "authoritative JSONL replay must beat stale index.json matter_id"
    );
    drop(replayed);

    // 4. Cold index.json rebuild (delete index.json completely)
    std::fs::remove_file(SessionIndex::path(&root)).expect("remove index.json");
    let rebuilt = AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        rebuilt.session_matter_id(&sid).as_deref(),
        Some(matter_b.id.as_str()),
        "cold rebuild without index.json must restore persisted matter_id"
    );

    // Clear binding back to None and verify stale index does not resurrect it
    rt.block_on(rebuilt.bind_session_matter(&memory, &sid, None))
        .expect("unbind matter");
    assert_eq!(rebuilt.session_matter_id(&sid), None);
    let mut resurrect_idx = SessionIndex::load(&root).expect("load index");
    resurrect_idx
        .sessions
        .iter_mut()
        .find(|r| r.id == sid)
        .unwrap()
        .matter_id = Some(matter_b.id);
    resurrect_idx.save(&root).expect("save resurrect index");
    drop(rebuilt);

    let after_clear =
        AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        after_clear.session_matter_id(&sid),
        None,
        "cleared matter_id must stay None even when stale index.json held an old value"
    );
    drop(after_clear);

    // Also verify hydrate_engine when history.json is absent restores matter_id from index.json
    let hydrate_root = matter_test_dir("hydrate");
    let hydrate_mem =
        MemoryService::open(MemoryService::default_db_path(&hydrate_root))
            .expect("open hydrate memory");
    let hydrate_handle =
        AgentHandle::with_config(hydrate_root.clone(), LlmConfig::default());
    let hm = hydrate_handle
        .runtime_handle()
        .block_on(hydrate_mem.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Hydrate Case".into(),
            contact_org: None,
        }))
        .expect("create hydrate matter");
    let hsid = hydrate_handle
        .create_router_session()
        .expect("create hydrate router");
    hydrate_handle
        .runtime_handle()
        .block_on(hydrate_handle.bind_session_matter(
            &hydrate_mem,
            &hsid,
            Some(hm.id.clone()),
        ))
        .expect("bind hydrate matter");
    drop(hydrate_handle);
    let _ = std::fs::remove_dir_all(hydrate_root.join("sessions").join("logs"));
    let _ = std::fs::remove_file(flowy_agent_core::SessionIndex::path(
        &hydrate_root,
    ));
    let hydrated =
        AgentHandle::with_config(hydrate_root.clone(), LlmConfig::default());
    assert_eq!(
        hydrated.session_matter_id(&hsid).as_deref(),
        Some(hm.id.as_str())
    );

    drop(hydrated);
    drop(hydrate_mem);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&hydrate_root);
}

#[test]
fn bind_session_matter_validates_rolls_back_and_has_zero_side_effects() {
    let root = matter_test_dir("validate");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();

    let active_matter = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Active Matter".into(),
            contact_org: None,
        }))
        .expect("create active matter");
    let archived_matter = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Archived Matter".into(),
            contact_org: None,
        }))
        .expect("create archived matter");
    rt.block_on(
        memory.archive_subject(
            archived_matter.id.clone(),
            archived_matter.row_rev,
        ),
    )
    .expect("archive matter");
    let contact = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "Outside Counsel".into(),
            contact_org: Some("LLP".into()),
        }))
        .expect("create contact");

    let sid = handle.create_router_session().expect("create router");
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    engine
        .create_session_with_role(
            "worker-child-1".into(),
            100,
            SessionOrigin::Home,
            None,
            SessionRole::Worker,
            Some(sid.clone()),
            WorkAccessMode::ReadOnly,
        )
        .expect("create worker");

    let capture_snapshot = || {
        let session = lock(&handle.inner.state.live)
            .get(&sid)
            .map(|sess| {
                (
                    sess.workspace.clone(),
                    sess.origin.clone(),
                    sess.updated_at,
                    sess.projection.lines.len(),
                )
            })
            .expect("live session");
        (
            session,
            handle.active_session_id(),
            flowy_core::fs::exists(root.join("runtime.sqlite"))
                .unwrap_or(false),
        )
    };
    let snapshot_before = capture_snapshot();

    // Invalid targets are all rejected before any mutation.
    for invalid in [
        SELF_SUBJECT_ID.to_owned(),
        contact.id,
        archived_matter.id,
        "sub-does-not-exist".to_owned(),
        String::new(),
        "   ".to_owned(),
        format!(" {} ", active_matter.id),
        format!("{}\0", active_matter.id),
    ] {
        assert!(
            rt.block_on(handle.bind_session_matter(
                &memory,
                &sid,
                Some(invalid.clone()),
            ))
            .is_err(),
            "must reject invalid matter target `{invalid:?}`"
        );
        assert_eq!(handle.session_matter_id(&sid), None);
    }

    // Worker session and unknown session are rejected.
    assert!(
        rt.block_on(handle.bind_session_matter(
            &memory,
            "worker-child-1",
            Some(active_matter.id.clone()),
        ))
        .is_err()
    );
    assert!(
        engine
            .set_session_matter_id(
                "worker-child-1",
                Some(active_matter.id.clone()),
            )
            .is_err(),
        "Engine::set_session_matter_id must reject Worker sessions"
    );
    assert!(
        rt.block_on(handle.bind_session_matter(
            &memory,
            "missing-session",
            Some(active_matter.id.clone()),
        ))
        .is_err()
    );

    // Valid bind succeeds with ZERO side effects on workspace/origin/lines/updated_at/runtime.sqlite.
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(active_matter.id.clone()),
    ))
    .expect("bind active matter");

    let snapshot_after = capture_snapshot();
    assert_eq!(
        snapshot_before, snapshot_after,
        "binding matter_id must not mutate workspace, origin, updated_at, lines, active session, or runtime.sqlite"
    );

    // Simulate index save failure -> must roll back BOTH live and engine!
    let other_matter = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Other Matter".into(),
            contact_org: None,
        }))
        .expect("create other matter");
    *lock(&handle.inner.state.load_failed) = true;
    assert!(
        rt.block_on(handle.bind_session_matter(
            &memory,
            &sid,
            Some(other_matter.id),
        ))
        .is_err(),
        "persist_index failure must fail bind_session_matter"
    );
    assert_eq!(
        handle.session_matter_id(&sid).as_deref(),
        Some(active_matter.id.as_str()),
        "failed bind must roll back engine matter_id"
    );
    assert_eq!(
        lock(&handle.inner.state.live)
            .get(&sid)
            .and_then(|s| s.matter_id.as_deref()),
        Some(active_matter.id.as_str()),
        "failed bind must roll back live matter_id"
    );

    drop(handle);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn route_revision_advances_on_every_route_transition_including_initial_and_clear()
 {
    let root = matter_test_dir("route-rev");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let r0 = handle.route_revision();

    let route_a = ServiceRouteDescriptor {
        channel: "flowy_cloud".into(),
        issuer: "https://issuer.example.com".into(),
        service: "flowy".into(),
        endpoint: "http://127.0.0.1:1/v1".into(),
        verified_subject: Some("uid:1".into()),
        billing_identity: "jwt".into(),
        credential_ref_version: None,
    };
    let route_b = ServiceRouteDescriptor {
        verified_subject: Some("uid:2".into()),
        ..route_a.clone()
    };

    let _ = handle.set_service_route(Some(route_a.clone()));
    let r1 = handle.route_revision();
    assert!(r1 > r0, "Unconfigured -> A must bump route_revision");

    let _ = handle.set_service_route(Some(route_a.clone()));
    assert_eq!(
        handle.route_revision(),
        r1,
        "identical route A -> A must not bump route_revision"
    );

    let _ = handle.set_service_route(Some(route_b.clone()));
    let r2 = handle.route_revision();
    assert!(r2 > r1, "A -> B must bump route_revision");

    let _ = handle.prepare_for_service_switch(LlmConfig::default());
    let r3 = handle.route_revision();
    assert!(r3 > r2, "sign-out must bump route_revision");

    let _ = handle.set_service_route(Some(route_a));
    let r4 = handle.route_revision();
    assert!(
        r4 > r3,
        "re-login A after sign-out must bump route_revision"
    );

    // Failed apply_config_with_route must NOT bump route_revision.
    handle.set_load_failed_for_test(true);
    assert!(
        handle
            .apply_config_with_route(LlmConfig::default(), Some(route_b))
            .is_err(),
        "load_failed must reject apply_config_with_route"
    );
    assert_eq!(
        handle.route_revision(),
        r4,
        "failed apply_config_with_route must leave route_revision unchanged"
    );
    handle.set_load_failed_for_test(false);

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm16_canary_zero_leakage_across_prompt_jsonl_queue_title_worker_and_http() {
    const CANARY_TITLE: &str = "CANARY_MEM_TITLE_9X7Q2";
    const CANARY_BODY: &str = "CANARY_MEM_BODY_SECRET_42Z8K_DO_NOT_TRANSMIT";

    let root = matter_test_dir("dm16-canary");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();

    let server = CapturingLlmServer::start(&rt, "Plain acknowledgement");
    let endpoint = server.base_url("/v1");
    let route = ServiceRouteDescriptor {
        channel: "flowy_cloud".into(),
        issuer: "https://issuer.example.com".into(),
        service: "flowy".into(),
        endpoint: endpoint.clone(),
        verified_subject: Some("uid:canary".into()),
        billing_identity: "jwt".into(),
        credential_ref_version: None,
    };
    handle
        .apply_config_with_route(
            LlmConfig {
                api_key: Some("jwt-canary".into()),
                base_url: endpoint,
                model: "mock-model".into(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            },
            Some(route),
        )
        .expect("apply route");

    let matter = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "Canary Matter".into(),
            contact_org: None,
        }))
        .expect("create matter");
    let item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: matter.id.clone(),
            matter_id: Some(matter.id.clone()),
            category: MemoryCategory::Redline,
            title: CANARY_TITLE.into(),
            body: CANARY_BODY.into(),
        }))
        .expect("create canary item");
    let canaries = [item.id.as_str(), CANARY_TITLE, CANARY_BODY];

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(matter.id.clone()),
    ))
    .expect("bind matter");

    // 1. Previewing locally via MemoryService MUST issue 0 HTTP requests.
    let query_gen = memory.current_query_generation();
    let preview = rt
        .block_on(memory.resolve_dialogue_preview(
            DialogueScope::MatterAndGlobal {
                matter_id: matter.id,
            },
            vec![PreviewSelectionRef {
                item_id: item.id.clone(),
                expected_rev: item.row_rev,
            }],
            query_gen,
        ))
        .expect("resolve preview");
    match preview {
        flowy_memory::ScopedReadOutcome::Fresh { value, .. } => {
            assert!(matches!(
                value.items.as_slice(),
                [PreviewItemStatus::Valid(resolved)] if resolved.body == CANARY_BODY
            ));
        }
        flowy_memory::ScopedReadOutcome::Stale { .. } => {
            panic!("unexpected stale")
        }
    }
    assert!(
        server.captured().is_empty(),
        "preview-only must issue 0 outbound HTTP requests"
    );

    // 2. PromptSubmission itself contains zero memory fields.
    let submission = PromptSubmission {
        text: "Draft a brief status update".into(),
        ..PromptSubmission::default()
    };
    let submission_json =
        serde_json::to_vec(&submission).expect("serialize PromptSubmission");
    assert_no_canary_in_bytes(&submission_json, "PromptSubmission", &canaries);

    // 3. Run normal Router turn, sidecar auto-title, acceptance queue, and Worker dispatch.
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }
    handle
        .submit_router_message(&sid, 1, &submission.text)
        .expect("submit router turn");
    wait_until_idle(&handle, &sid);

    let engine = lock(&handle.inner.engine).clone().expect("engine");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = false;
        sess.auto_title_pending = true;
    }
    let title_sig = CancelToken::new();
    let claim = try_claim_auto_title(&handle.inner.state, &sid, &title_sig)
        .expect("claim title");
    rt.block_on(generate_title(
        AutoTitleRequest {
            weak_harness: Arc::downgrade(&handle.inner),
            engine: Arc::clone(&engine),
            state: Arc::clone(&handle.inner.state),
            config: handle.current_config(),
            signal: title_sig,
            id: sid.clone(),
            prompt: submission.text,
            expected_epoch: handle.service_epoch(),
        },
        claim,
    ));

    let queue = AcceptanceQueue::new(root.clone());
    let _ = queue
        .accept_with_target(
            Some(&sid),
            "Queued follow-up",
            true,
            None,
            None,
            now_ms(),
        )
        .expect("enqueue receipt");

    let dispatched = handle
        .inner
        .dispatch_work_from_router(
            &sid,
            DispatchWorkRequest {
                brief: "Inspect status".into(),
                ..DispatchWorkRequest::default()
            },
        )
        .expect("dispatch worker");
    assert_eq!(
        handle.session_matter_id(&dispatched.work_id),
        None,
        "child Worker must never inherit matter_id"
    );
    wait_until_idle(&handle, &dispatched.work_id);

    let captured = server.captured();
    assert!(
        !captured.is_empty(),
        "expected mock LLM to capture at least one outbound request"
    );
    for (idx, raw) in captured.iter().enumerate() {
        assert_no_canary_in_bytes(
            raw.as_bytes(),
            &format!("HTTP request #{idx}"),
            &canaries,
        );
    }

    // 4. Scan ALL session artifacts on disk (index.json, JSONL, acceptance queue, etc.)
    //    excluding memory.sqlite itself.
    for (path, bytes) in collect_all_files_text(&root.join("sessions")) {
        assert_no_canary_in_bytes(
            &bytes,
            &format!("session file {}", path.display()),
            &canaries,
        );
    }

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

struct PrivateMemoryFixture {
    matter_a_id: String,
    matter_b_id: String,
    global_item: flowy_memory::MemoryItem,
    matter_a_item: flowy_memory::MemoryItem,
    muted_item: flowy_memory::MemoryItem,
    canaries: Vec<String>,
}

fn seed_private_memory_fixture(
    rt: &tokio::runtime::Handle,
    memory: &MemoryService,
) -> PrivateMemoryFixture {
    let matter_a = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "T6B-Matter-Alpha".into(),
            contact_org: None,
        }))
        .expect("create matter A");
    let matter_b = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "T6B-Matter-Beta".into(),
            contact_org: None,
        }))
        .expect("create matter B");
    let contact = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Contact,
            name: "T6B-Contact-Wang".into(),
            contact_org: Some("T6B-Org".into()),
        }))
        .expect("create contact");

    let global_item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.into(),
            matter_id: None,
            category: MemoryCategory::Redline,
            title: "T6B_GLOBAL_TITLE_9101".into(),
            body: "T6B_GLOBAL_SECRET_BODY_9101".into(),
        }))
        .expect("create global item");
    let matter_a_item = rt
        .block_on(memory.create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter_a.id.clone(),
                matter_id: Some(matter_a.id.clone()),
                category: MemoryCategory::Fact,
                title: "T6B_MATTER_A_TITLE_9102".into(),
                body: "T6B_MATTER_A_SECRET_BODY_9102".into(),
            },
            Some("T6B_MATTER_A_EXCERPT_ONLY_9102".into()),
        ))
        .expect("create matter A item");
    let matter_b_item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: matter_b.id.clone(),
            matter_id: Some(matter_b.id.clone()),
            category: MemoryCategory::Fact,
            title: "T6B_MATTER_B_TITLE_9103".into(),
            body: "T6B_MATTER_B_SECRET_BODY_9103".into(),
        }))
        .expect("create matter B item");
    let contact_item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: contact.id,
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "T6B_CONTACT_TITLE_9104".into(),
            body: "T6B_CONTACT_SECRET_BODY_9104".into(),
        }))
        .expect("create contact item");
    let muted_raw = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: matter_a.id.clone(),
            matter_id: Some(matter_a.id.clone()),
            category: MemoryCategory::Note,
            title: "T6B_MUTED_TITLE_9105".into(),
            body: "T6B_MUTED_SECRET_BODY_9105".into(),
        }))
        .expect("create muted item");
    let muted_item = rt
        .block_on(memory.set_item_status(flowy_memory::SetItemStatusInput {
            scope: flowy_memory::ManageScope::Matter {
                matter_id: matter_a.id.clone(),
            },
            item_id: muted_raw.id,
            expected_rev: muted_raw.row_rev,
            status: flowy_memory::MemoryStatus::Muted,
        }))
        .expect("mute item");
    let forgotten_item = rt
        .block_on(memory.create_item_with_excerpt(
            CreateItemInput {
                subject_id: matter_a.id.clone(),
                matter_id: Some(matter_a.id.clone()),
                category: MemoryCategory::Redline,
                title: "T6B_FORGOTTEN_TITLE_9106".into(),
                body: "T6B_FORGOTTEN_SECRET_BODY_9106".into(),
            },
            Some("T6B_FORGOTTEN_EXCERPT_9106".into()),
        ))
        .expect("create forgotten item");
    rt.block_on(memory.forget_item(flowy_memory::ForgetItemInput {
        scope: flowy_memory::ManageScope::Matter {
            matter_id: matter_a.id.clone(),
        },
        item_id: forgotten_item.id.clone(),
        expected_rev: forgotten_item.row_rev,
        include_archived: false,
    }))
    .expect("forget item");

    let canaries = vec![
        global_item.id.clone(),
        "T6B_GLOBAL_TITLE_9101".into(),
        "T6B_GLOBAL_SECRET_BODY_9101".into(),
        matter_a_item.id.clone(),
        "T6B_MATTER_A_TITLE_9102".into(),
        "T6B_MATTER_A_SECRET_BODY_9102".into(),
        "T6B_MATTER_A_EXCERPT_ONLY_9102".into(),
        matter_b_item.id,
        "T6B_MATTER_B_TITLE_9103".into(),
        "T6B_MATTER_B_SECRET_BODY_9103".into(),
        contact_item.id,
        "T6B_CONTACT_TITLE_9104".into(),
        "T6B_CONTACT_SECRET_BODY_9104".into(),
        muted_item.id.clone(),
        "T6B_MUTED_TITLE_9105".into(),
        "T6B_MUTED_SECRET_BODY_9105".into(),
        forgotten_item.id,
        "T6B_FORGOTTEN_TITLE_9106".into(),
        "T6B_FORGOTTEN_SECRET_BODY_9106".into(),
        "T6B_FORGOTTEN_EXCERPT_9106".into(),
    ];

    PrivateMemoryFixture {
        matter_a_id: matter_a.id,
        matter_b_id: matter_b.id,
        global_item,
        matter_a_item,
        muted_item,
        canaries,
    }
}

fn configure_live_capturing_route(
    handle: &AgentHandle,
    server: &CapturingLlmServer,
    subject: &str,
) {
    let endpoint = server.base_url("/v1");
    let route = ServiceRouteDescriptor {
        channel: "flowy_cloud".into(),
        issuer: "https://issuer.example.com".into(),
        service: "flowy".into(),
        endpoint: endpoint.clone(),
        verified_subject: Some(subject.into()),
        billing_identity: "jwt".into(),
        credential_ref_version: None,
    };
    handle
        .apply_config_with_route(
            LlmConfig {
                api_key: Some("jwt-t6b".into()),
                base_url: endpoint,
                model: "mock-model".into(),
                provider: "flowy".into(),
                ..LlmConfig::default()
            },
            Some(route),
        )
        .expect("apply live route");
}

fn assert_captured_and_disk_clean(
    server: &CapturingLlmServer,
    root: &Path,
    canaries: &[String],
    min_requests: usize,
    label: &str,
) {
    let canary_refs: Vec<&str> = canaries.iter().map(String::as_str).collect();
    let captured = server.captured();
    assert!(
        captured.len() >= min_requests,
        "{label}: expected at least {min_requests} outbound HTTP request(s), got {}",
        captured.len()
    );
    for (idx, raw) in captured.iter().enumerate() {
        assert_no_canary_in_bytes(
            raw.as_bytes(),
            &format!("{label} HTTP request #{idx}"),
            &canary_refs,
        );
    }
    for (path, bytes) in collect_all_files_text(&root.join("sessions")) {
        assert_no_canary_in_bytes(
            &bytes,
            &format!("{label} session file {}", path.display()),
            &canary_refs,
        );
    }
}

#[test]
fn t6b_01_ordinary_submit_unbound_zero_private_memory_leak() {
    let root = matter_test_dir("t6b-01-unbound");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Unbound ordinary ack");
    configure_live_capturing_route(&handle, &server, "uid:t6b01");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }
    let gen0 = handle.context_generation();
    handle
        .submit_router_direct_submission_if_active(
            0x6b01_0001,
            PromptSubmission {
                text: "普通未绑定提交：请整理今日待办".into(),
                ..PromptSubmission::default()
            },
            None,
            Some(&sid),
            gen0,
            None,
        )
        .expect("submit unbound");
    wait_until_idle(&handle, &sid);

    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        1,
        "t6b_01_unbound_submit",
    );
    assert!(
        server
            .captured()
            .iter()
            .any(|raw| raw.contains("普通未绑定提交：请整理今日待办"))
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_02_ordinary_submit_bound_matter_zero_private_memory_leak() {
    let root = matter_test_dir("t6b-02-bound");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Bound ordinary ack");
    configure_live_capturing_route(&handle, &server, "uid:t6b02");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }
    let gen0 = handle.context_generation();
    handle
        .submit_router_direct_submission_if_active(
            0x6b02_0001,
            PromptSubmission {
                text: "已绑定事项普通提交：请输出会议纪要框架".into(),
                ..PromptSubmission::default()
            },
            None,
            Some(&sid),
            gen0,
            None,
        )
        .expect("submit bound");
    wait_until_idle(&handle, &sid);

    let engine = lock(&handle.inner.engine).clone().expect("engine");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = false;
        sess.auto_title_pending = true;
    }
    let title_sig = CancelToken::new();
    let claim = try_claim_auto_title(&handle.inner.state, &sid, &title_sig)
        .expect("claim auto title");
    rt.block_on(generate_title(
        AutoTitleRequest {
            weak_harness: Arc::downgrade(&handle.inner),
            engine,
            state: Arc::clone(&handle.inner.state),
            config: handle.current_config(),
            signal: title_sig,
            id: sid,
            prompt: "已绑定事项普通提交：请输出会议纪要框架".into(),
            expected_epoch: handle.service_epoch(),
        },
        claim,
    ));

    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        2,
        "t6b_02_bound_submit_and_title",
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_03_ordinary_submit_busy_followup_queue_drain_zero_leak() {
    let root = matter_test_dir("t6b-03-followup");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Followup ack");
    configure_live_capturing_route(&handle, &server, "uid:t6b03");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }

    handle
        .enqueue_router_followup_for_test(
            &sid,
            flowy_agent_core::PendingRouterFollowup {
                submission_id: "submission-00000000000000000000000000006b03"
                    .into(),
                text: "排队跟进消息：补齐周报重点".into(),
                reply_to_object_id: None,
                created_at_ms: now_ms(),
                submission: Some(PromptSubmission {
                    text: "排队跟进消息：补齐周报重点".into(),
                    ..PromptSubmission::default()
                }),
                turn_scope: Some(flowy_agent_core::TurnScope::home()),
            },
        )
        .expect("enqueue followup");
    handle
        .submit_router_message(&sid, 0x6b03_0001, "主消息：开始汇总")
        .expect("submit first message");

    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(12));
    while Instant::now() < deadline {
        wait_until_idle(&handle, &sid);
        if handle.pending_router_followups(&sid).is_empty()
            && server.captured().len() >= 2
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    assert!(
        handle.pending_router_followups(&sid).is_empty(),
        "queued followup should have drained"
    );
    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        2,
        "t6b_03_followup_drain",
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_04_retry_after_failed_submit_zero_private_memory_leak() {
    let root = matter_test_dir("t6b-04-retry-submit");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Retry ack");
    configure_live_capturing_route(&handle, &server, "uid:t6b04-a");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }

    configure_live_capturing_route(&handle, &server, "uid:t6b04-b");
    let gen_fail = handle.context_generation();
    let first_err = handle.submit_router_direct_submission_if_active(
        0x6b04_0001,
        PromptSubmission {
            text: "失败后重试消息：输出风险清单".into(),
            ..PromptSubmission::default()
        },
        None,
        Some(&sid),
        gen_fail,
        None,
    );
    assert!(
        first_err.is_err(),
        "unconfirmed route must fail initial submit"
    );
    assert_eq!(
        server.captured().len(),
        0,
        "failed submit before route confirmation must send 0 HTTP requests"
    );

    if let crate::SessionRouteStatus::ConfirmationRequired {
        confirmation,
        ..
    } = handle.session_route_status(&sid)
    {
        handle
            .confirm_session_route(&confirmation)
            .expect("confirm session route");
    }
    let gen_ok = handle.context_generation();
    handle
        .submit_router_direct_submission_if_active(
            0x6b04_0001,
            PromptSubmission {
                text: "失败后重试消息：输出风险清单".into(),
                ..PromptSubmission::default()
            },
            None,
            Some(&sid),
            gen_ok,
            None,
        )
        .expect("retry submit succeeds");
    wait_until_idle(&handle, &sid);

    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        1,
        "t6b_04_retry_after_failed_submit",
    );
    assert!(
        server
            .captured()
            .iter()
            .any(|raw| raw.contains("失败后重试消息：输出风险清单"))
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_05_retry_dead_receipt_and_retry_delivery_zero_leak() {
    let root = matter_test_dir("t6b-05-retry-receipt-delivery");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    handle.set_autonomous_drain(true);
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Dead receipt retried");
    configure_live_capturing_route(&handle, &server, "uid:t6b05");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }

    let queue = AcceptanceQueue::new(root.clone());
    let receipt = queue
        .accept_with_target(
            Some(&sid),
            "死信回执重试：核对交付目录",
            true,
            None,
            None,
            now_ms(),
        )
        .expect("accept receipt");
    let lease_taken = queue
        .take(&receipt.id, "t6b-worker", now_ms(), 60_000)
        .expect("take receipt");
    assert!(lease_taken.is_some());
    assert!(
        queue
            .give_up(&receipt.id, "t6b-worker", now_ms())
            .expect("give up")
    );
    handle
        .apply_card_action(crate::CardAction::RetryDeadReceipt {
            receipt_id: receipt.id,
        })
        .expect("retry dead receipt");
    let deadline =
        Instant::now() + flowy_core::test_wait_timeout(Duration::from_secs(12));
    while Instant::now() < deadline {
        wait_until_idle(&handle, &sid);
        if !server.captured().is_empty()
            && queue.pending().is_ok_and(|p| p.is_empty())
        {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }

    let posts_before_delivery_retry = server.captured().len();
    assert!(
        posts_before_delivery_retry >= 1,
        "dead receipt retry should have dispatched an HTTP request"
    );

    let _ = handle.retry_delivery(Some(&sid));
    assert_eq!(
        server.captured().len(),
        posts_before_delivery_retry,
        "retry_delivery must never issue extra model HTTP requests"
    );

    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        1,
        "t6b_05_retry_dead_receipt_and_delivery",
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_06_work_revision_direct_and_retry_zero_private_memory_leak() {
    let root = matter_test_dir("t6b-06-revision");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    handle.set_autonomous_drain(true);
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Revision completed");
    configure_live_capturing_route(&handle, &server, "uid:t6b06");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }

    let wait_worker_posts = |target_posts: usize, work_id: &str| {
        let deadline = Instant::now()
            + flowy_core::test_wait_timeout(Duration::from_secs(12));
        while Instant::now() < deadline {
            wait_until_idle(&handle, work_id);
            if server.captured().len() >= target_posts {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        wait_until_idle(&handle, work_id);
    };

    let dispatched = handle
        .inner
        .dispatch_work_from_router(
            &sid,
            DispatchWorkRequest {
                brief: "初版工单：整理项目进度".into(),
                ..DispatchWorkRequest::default()
            },
        )
        .expect("dispatch initial work");
    assert_eq!(
        handle.session_matter_id(&dispatched.work_id),
        None,
        "Worker must never inherit parent Router matter_id"
    );
    wait_worker_posts(1, &dispatched.work_id);

    let posts_after_initial = server.captured().len();
    assert!(posts_after_initial >= 1);

    let rev1 = handle
        .revise_work(
            &sid,
            &dispatched.work_id,
            "修订一：补充里程碑日期",
            "t6b-rev-req-1",
        )
        .expect("revise_work #1");
    assert!(!rev1.deduplicated);
    wait_worker_posts(posts_after_initial + 1, &dispatched.work_id);
    let posts_after_rev1 = server.captured().len();
    assert!(
        posts_after_rev1 > posts_after_initial,
        "revise_work #1 must execute Worker turn"
    );

    let replay = handle
        .revise_work(
            &sid,
            &dispatched.work_id,
            "修订一：补充里程碑日期",
            "t6b-rev-req-1",
        )
        .expect("idempotent replay");
    assert!(replay.deduplicated);

    let rev2 = handle
        .revise_work(
            &sid,
            &dispatched.work_id,
            "修订二：仅保留三项核心结论",
            "t6b-rev-req-2",
        )
        .expect("revise_work #2");
    assert!(!rev2.deduplicated);
    wait_worker_posts(posts_after_rev1 + 1, &dispatched.work_id);

    assert_eq!(
        handle.session_matter_id(&dispatched.work_id),
        None,
        "revised Worker must remain free of matter_id"
    );
    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        posts_after_rev1 + 1,
        "t6b_06_work_revision",
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_07_scheduled_automation_agent_task_and_reminder_zero_leak() {
    use flowy_automation::schedule::TriggerSpec;
    use flowy_automation::{
        Access, Action, Automation, AutomationId, AutomationService,
        AutomationStore, CancelToken as AutoCancel, Run, RunId, RunOutcome,
        RunStatus, Worker, WorkerConfig, now_ms as auto_now_ms,
    };

    let root = matter_test_dir("t6b-07-scheduled");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    handle.set_autonomous_drain(true);
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "Scheduled task finished");
    configure_live_capturing_route(&handle, &server, "uid:t6b07");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");
    if let Some(sess) = lock(&handle.inner.state.live).get_mut(&sid) {
        sess.titled = true;
        sess.auto_title_pending = false;
    }

    handle.set_automation_account(Some("t6b-acct".into()));
    let store = Arc::new(AutomationStore::open_in_memory().expect("store"));
    let worker = Worker::start(
        Arc::clone(&store),
        handle.automation_executor(),
        WorkerConfig {
            tick: Duration::from_secs(3600),
            run_timeout: Duration::from_secs(60),
        },
        rt.clone(),
    );
    handle.set_automation_service(Some(Arc::new(AutomationService::new(
        store, worker,
    ))));
    let executor = handle.automation_executor();
    let scope_json =
        serde_json::to_string(&flowy_agent_core::TurnScope::home())
            .expect("scope json");

    let now_i64 = auto_now_ms();
    let reminder_auto = Automation {
        owner_key: Some("t6b-acct".into()),
        id: AutomationId::generate(),
        conversation_id: sid.clone(),
        title: "定时提醒检查".into(),
        action: Action::Reminder {
            text: "请准时参加下午站会".into(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: now_i64 + 60_000,
        },
        access: Access::Read,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: now_i64,
        updated_at_ms: now_i64,
        context_scope_json: Some(scope_json.clone()),
    };
    let reminder_report = rt.block_on(executor.run(
        &reminder_auto,
        RunId::generate(),
        AutoCancel::default(),
    ));
    assert_eq!(
        reminder_report.outcome,
        RunOutcome::Succeeded,
        "reminder run must succeed"
    );
    assert_eq!(
        server.captured().len(),
        0,
        "scheduled Reminder must emit 0 LLM HTTP requests"
    );
    if let crate::SessionRouteStatus::ConfirmationRequired {
        confirmation,
        ..
    } = handle.session_route_status(&sid)
    {
        handle
            .confirm_session_route(&confirmation)
            .expect("confirm route after reminder history");
    }

    let task_auto = Automation {
        owner_key: Some("t6b-acct".into()),
        id: AutomationId::generate(),
        conversation_id: sid,
        title: "定时巡检汇报".into(),
        action: Action::AgentTask {
            prompt: "定时汇总当前工作区待处理事项".into(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: now_i64 + 60_000,
        },
        access: Access::Read,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: now_i64,
        updated_at_ms: now_i64,
        context_scope_json: Some(scope_json),
    };
    assert!(
        executor.is_ready(&task_auto),
        "scheduled AgentTask must be ready on allowed route"
    );
    let run_id = RunId::generate();
    let task_report =
        rt.block_on(executor.run(&task_auto, run_id, AutoCancel::default()));
    assert_eq!(
        task_report.outcome,
        RunOutcome::Succeeded,
        "scheduled AgentTask must succeed"
    );
    let mut finished_run = Run::started(task_auto.id, auto_now_ms());
    finished_run.id = run_id;
    finished_run.status = RunStatus::Succeeded;
    finished_run.finished_at_ms = Some(auto_now_ms());
    finished_run.output = task_report.output;
    assert!(
        rt.block_on(executor.deliver(&task_auto, &finished_run)),
        "scheduled AgentTask result must deliver back to conversation"
    );

    assert_captured_and_disk_clean(
        &server,
        &root,
        &fixture.canaries,
        1,
        "t6b_07_scheduled_automation",
    );
    assert!(
        server
            .captured()
            .iter()
            .any(|raw| raw.contains("定时汇总当前工作区待处理事项")),
        "captured HTTP request must contain the scheduled prompt"
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}

#[test]
fn t6b_08_preview_and_pre_gate_blocked_qa_emit_strictly_zero_http_requests() {
    use crate::handle::isolated_memory_qa::IsolatedMemoryQaRequest;
    use flowy_memory::{
        ConfirmedMemoryRef, DialogueCandidateQuery, PageRequest,
    };

    let root = matter_test_dir("t6b-08-preview-zero-http");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();
    let server = CapturingLlmServer::start(&rt, "MUST_NEVER_BE_CALLED");
    configure_live_capturing_route(&handle, &server, "uid:t6b08");
    let fixture = seed_private_memory_fixture(&rt, &memory);

    let sid = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_a_id.clone()),
    ))
    .expect("bind matter A");

    let qgen = memory.current_query_generation();
    let _ = rt
        .block_on(memory.list_dialogue_candidates(
            DialogueCandidateQuery {
                scope: DialogueScope::MatterAndGlobal {
                    matter_id: fixture.matter_a_id.clone(),
                },
                search_query: "T6B".into(),
                page: PageRequest::default(),
            },
            qgen,
        ))
        .expect("list candidates");
    let preview = rt
        .block_on(memory.resolve_dialogue_preview(
            DialogueScope::MatterAndGlobal {
                matter_id: fixture.matter_a_id.clone(),
            },
            vec![
                PreviewSelectionRef {
                    item_id: fixture.global_item.id.clone(),
                    expected_rev: fixture.global_item.row_rev,
                },
                PreviewSelectionRef {
                    item_id: fixture.matter_a_item.id.clone(),
                    expected_rev: fixture.matter_a_item.row_rev,
                },
                PreviewSelectionRef {
                    item_id: fixture.muted_item.id.clone(),
                    expected_rev: fixture.muted_item.row_rev,
                },
            ],
            qgen,
        ))
        .expect("resolve preview");
    match preview {
        flowy_memory::ScopedReadOutcome::Fresh { value, .. } => {
            assert_eq!(value.items.len(), 3);
            assert!(matches!(value.items[0], PreviewItemStatus::Valid(_)));
            assert!(matches!(value.items[1], PreviewItemStatus::Valid(_)));
            assert!(matches!(
                value.items[2],
                PreviewItemStatus::Unavailable { .. }
            ));
        }
        flowy_memory::ScopedReadOutcome::Stale { .. } => {
            panic!("expected fresh preview");
        }
    }

    let muted_req = IsolatedMemoryQaRequest {
        operation_id: "t6b08-muted".into(),
        session_id: sid.clone(),
        expected_matter_id: Some(fixture.matter_a_id.clone()),
        scope: DialogueScope::MatterAndGlobal {
            matter_id: fixture.matter_a_id.clone(),
        },
        expected_service_epoch: handle.service_epoch(),
        expected_route_revision: handle.route_revision(),
        expected_destination: handle.isolated_qa_destination(),
        question: "试探静音记忆".into(),
        items: vec![ConfirmedMemoryRef {
            item_id: fixture.muted_item.id.clone(),
            expected_rev: fixture.muted_item.row_rev,
            expected_title: fixture.muted_item.title.clone(),
            expected_body: fixture.muted_item.body.clone(),
        }],
        timeout: Duration::from_secs(3),
    };
    assert!(
        rt.block_on(handle.run_isolated_memory_qa(&memory, muted_req))
            .is_err()
    );

    let stale_matter_req = IsolatedMemoryQaRequest {
        operation_id: "t6b08-switched".into(),
        session_id: sid.clone(),
        expected_matter_id: Some(fixture.matter_a_id.clone()),
        scope: DialogueScope::MatterAndGlobal {
            matter_id: fixture.matter_a_id,
        },
        expected_service_epoch: handle.service_epoch(),
        expected_route_revision: handle.route_revision(),
        expected_destination: handle.isolated_qa_destination(),
        question: "切事项后拦截".into(),
        items: vec![ConfirmedMemoryRef {
            item_id: fixture.matter_a_item.id.clone(),
            expected_rev: fixture.matter_a_item.row_rev,
            expected_title: fixture.matter_a_item.title.clone(),
            expected_body: fixture.matter_a_item.body.clone(),
        }],
        timeout: Duration::from_secs(3),
    };
    rt.block_on(handle.bind_session_matter(
        &memory,
        &sid,
        Some(fixture.matter_b_id),
    ))
    .expect("switch to matter B");
    assert!(
        rt.block_on(handle.run_isolated_memory_qa(&memory, stale_matter_req))
            .is_err()
    );

    assert_eq!(
        server.captured().len(),
        0,
        "all preview and pre-gate blocked Q&A operations must emit strictly 0 HTTP requests"
    );

    drop(handle);
    drop(memory);
    let _ = flowy_core::fs::remove_dir_all(&root);
}
