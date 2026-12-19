use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use flowy_agent_core::{
    PendingCard, PendingRouterFollowup, PromptSubmission, SessionOrigin,
    SessionRole, WorkAccessMode,
};
use flowy_memory::{
    ConfirmedMemoryRef, CreateItemInput, CreateSubjectInput, DialogueScope,
    ForgetItemInput, ManageScope, MemoryCategory, MemoryError, MemoryItem,
    MemoryService, MemoryStatus, MemoryUsageOutcome, SELF_SUBJECT_ID,
    ScopedReadOutcome, SetItemStatusInput, SettleUsageInput, SubjectKind,
    UpdateItemInput,
};
use serde_json::Value;

use super::*;
use crate::handle::isolated_memory_qa::{
    IsolatedMemoryQaRequest, IsolatedQaError, IsolatedQaTestHooks,
    MAX_ISOLATED_QA_MEMORY_CHARS, check_isolated_qa_token_budget,
    compose_isolated_qa_prompts, count_isolated_qa_memory_chars,
    render_isolated_qa_memory_block,
};
use crate::route_identity::{CredentialRefVersion, ServiceRouteDescriptor};

#[derive(Clone)]
struct CapturedPost {
    head: String,
    body: String,
}

/// Bounded single-use test barrier that panics instead of deadlocking CI if one
/// side exits early before reaching the hook.
struct Barrier {
    parties: usize,
    arrived: Mutex<usize>,
    cv: Condvar,
}

impl Barrier {
    const fn new(parties: usize) -> Self {
        Self {
            parties,
            arrived: Mutex::new(0),
            cv: Condvar::new(),
        }
    }

    fn wait(&self) {
        let mut count = self.arrived.lock().expect("barrier lock");
        *count += 1;
        if *count >= self.parties {
            self.cv.notify_all();
            drop(count);
            return;
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while *count < self.parties {
            let remaining =
                deadline.saturating_duration_since(std::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "test barrier timed out after 10s (arrived={}/{})",
                *count,
                self.parties
            );
            let (guard, _) = self
                .cv
                .wait_timeout(count, remaining)
                .expect("barrier wait");
            count = guard;
        }
        drop(count);
    }
}

enum MockReply {
    Json200(String),
    Sse200(String),
    Status {
        code: u16,
        extra_headers: String,
    },
    DropAfterHeaders,
    Hang(Duration),
    BarrierThenJson200 {
        on_received: Arc<Barrier>,
        release: Arc<Barrier>,
        content: String,
    },
}

fn read_http_post(stream: &mut TcpStream) -> Option<CapturedPost> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set read timeout");
    let mut buf = Vec::new();
    let mut tmp = [0_u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut tmp).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let content_len = head
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end.saturating_add(content_len) {
        let n = stream.read(&mut tmp).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = buf.len().min(header_end.saturating_add(content_len));
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    Some(CapturedPost { head, body })
}

struct MockListener {
    base_url: String,
    count: Arc<AtomicUsize>,
    posts: Arc<Mutex<Vec<CapturedPost>>>,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
}

impl Drop for MockListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn spawn_listener(replies: Vec<MockReply>) -> MockListener {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local_addr");
    let count = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let count_c = Arc::clone(&count);
    let posts_c = Arc::clone(&posts);
    let stop_c = Arc::clone(&stop);
    let mut queue = VecDeque::from(replies);
    thread::spawn(move || {
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if stop_c.load(Ordering::SeqCst) {
                break;
            }
            let Some(post) = read_http_post(&mut stream) else {
                continue;
            };
            count_c.fetch_add(1, Ordering::SeqCst);
            posts_c.lock().expect("lock posts").push(post);
            match queue.pop_front() {
                Some(MockReply::Json200(content)) => {
                    let body = serde_json::json!({
                        "choices": [{ "message": { "content": content } }]
                    })
                    .to_string();
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(raw.as_bytes());
                    let _ = stream.flush();
                }
                Some(MockReply::Sse200(content)) => {
                    let body = format!(
                        "data: {}\n\ndata: [DONE]\n\n",
                        serde_json::json!({
                            "id": "chatcmpl-ord",
                            "object": "chat.completion.chunk",
                            "choices": [{ "index": 0, "delta": { "role": "assistant", "content": content }, "finish_reason": "stop" }]
                        })
                    );
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(raw.as_bytes());
                    let _ = stream.flush();
                }
                Some(MockReply::Status {
                    code,
                    extra_headers,
                }) => {
                    let raw = format!(
                        "HTTP/1.1 {code} ERR\r\n{extra_headers}Content-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                    );
                    let _ = stream.write_all(raw.as_bytes());
                    let _ = stream.flush();
                }
                Some(MockReply::DropAfterHeaders) => {
                    let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 120\r\n\r\n{\"cut";
                    let _ = stream.write_all(raw);
                    let _ = stream.flush();
                    drop(stream);
                }
                Some(MockReply::Hang(dur)) => {
                    thread::sleep(dur);
                }
                Some(MockReply::BarrierThenJson200 {
                    on_received,
                    release,
                    content,
                }) => {
                    on_received.wait();
                    release.wait();
                    let body = serde_json::json!({
                        "choices": [{ "message": { "content": content } }]
                    })
                    .to_string();
                    let raw = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(raw.as_bytes());
                    let _ = stream.flush();
                }
                None => {
                    let _ = stream.write_all(
                        b"HTTP/1.1 500 Unexpected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    let _ = stream.flush();
                }
            }
        }
    });
    MockListener {
        base_url: format!("http://{addr}/v1"),
        count,
        posts,
        stop,
        addr,
    }
}

fn qa_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowy-agent-isoqa-{tag}-{}-{}",
        std::process::id(),
        next_stamp()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create isoqa dir");
    dir
}

fn live_cfg(base_url: String) -> LlmConfig {
    LlmConfig {
        api_key: Some("iso-test-key".to_owned()),
        base_url,
        model: "iso-test-model".to_owned(),
        provider: "openai".to_owned(),
        context_window: 0,
        max_tokens: 128,
        supports_vision: Some(false),
    }
}

fn confirmed_of(item: &MemoryItem) -> ConfirmedMemoryRef {
    ConfirmedMemoryRef {
        item_id: item.id.clone(),
        expected_rev: item.row_rev,
        expected_title: item.title.clone(),
        expected_body: item.body.clone(),
    }
}

fn make_req(
    handle: &AgentHandle,
    op_id: &str,
    session_id: &str,
    matter_id: Option<String>,
    scope: DialogueScope,
    question: &str,
    items: Vec<ConfirmedMemoryRef>,
) -> IsolatedMemoryQaRequest {
    IsolatedMemoryQaRequest {
        operation_id: op_id.to_owned(),
        session_id: session_id.to_owned(),
        expected_matter_id: matter_id,
        scope,
        expected_service_epoch: handle.service_epoch(),
        expected_route_revision: handle.route_revision(),
        expected_destination: handle.isolated_qa_destination(),
        question: question.to_owned(),
        items,
        timeout: Duration::from_secs(5),
    }
}

fn test_route(
    endpoint: &str,
    key: &str,
    subject: &str,
) -> ServiceRouteDescriptor {
    ServiceRouteDescriptor {
        channel: "byok".to_owned(),
        issuer: "local-test".to_owned(),
        service: "openai".to_owned(),
        endpoint: endpoint.to_owned(),
        verified_subject: Some(subject.to_owned()),
        billing_identity: "byok".to_owned(),
        credential_ref_version: CredentialRefVersion::from_secret(key),
    }
}

fn usage_outcomes(
    rt: &tokio::runtime::Handle,
    memory: &MemoryService,
    scope: ManageScope,
    item_id: &str,
) -> Vec<MemoryUsageOutcome> {
    let g = memory.current_query_generation();
    match rt
        .block_on(memory.list_manage_item_usage(
            scope,
            item_id.to_owned(),
            true,
            g,
        ))
        .expect("list usage")
    {
        ScopedReadOutcome::Fresh { value, .. } => {
            value.into_iter().map(|r| r.outcome).collect()
        }
        ScopedReadOutcome::Stale { .. } => panic!("expected fresh usage"),
    }
}

#[test]
fn dm18_and_dm22f_positive_one_and_five_order_prefix_double_click_and_rejects()
{
    let root = qa_test_dir("dm18");
    let listener = spawn_listener(vec![
        MockReply::Json200("ANSWER_ONE_8801".to_owned()),
        MockReply::Json200("ANSWER_FIVE_8802".to_owned()),
    ]);
    let (base_url, count, posts) = (
        listener.base_url.clone(),
        Arc::clone(&listener.count),
        Arc::clone(&listener.posts),
    );
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), live_cfg(base_url));
    let rt = handle.runtime_handle();

    let matter = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".to_owned(),
            contact_org: None,
        }))
        .expect("matter");
    let mut items = Vec::new();
    for idx in 1..=6 {
        let excerpt = (idx == 1)
            .then(|| "DM22F_EXCERPT_MUST_NEVER_LEAVE_LOCAL_9901".to_owned());
        let it = rt
            .block_on(memory.create_item_with_excerpt(
                CreateItemInput {
                    subject_id: matter.id.clone(),
                    matter_id: Some(matter.id.clone()),
                    category: MemoryCategory::Fact,
                    title: format!("条目{idx}"),
                    body: format!("正文标记_ITEM_{idx}_CANARY"),
                },
                excerpt,
            ))
            .expect("create item");
        items.push(it);
    }

    let router_id = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &router_id,
        Some(matter.id.clone()),
    ))
    .expect("bind");
    let scope = DialogueScope::Matter {
        matter_id: matter.id.clone(),
    };

    // 1 item positive: exact POST, no tools, source_excerpt canary absent.
    let req1 = make_req(
        &handle,
        "op-1",
        &router_id,
        Some(matter.id.clone()),
        scope.clone(),
        "请问条目1是什么？",
        vec![confirmed_of(&items[0])],
    );
    let out1 = rt
        .block_on(handle.run_isolated_memory_qa(&memory, req1.clone()))
        .expect("1 item ok");
    assert_eq!(out1.answer, "ANSWER_ONE_8801");
    assert!(out1.usage_settled);

    // Double-click replay with same operation_id -> DuplicateOperation, 0 extra POST.
    let dup_err = rt
        .block_on(handle.run_isolated_memory_qa(&memory, req1))
        .expect_err("dup op must fail");
    assert_eq!(dup_err, IsolatedQaError::DuplicateOperation);

    // 5 items in custom reverse order [5, 4, 3, 2, 1]: order preserved, same static prefix.
    let five_refs: Vec<_> =
        items[0..5].iter().rev().map(confirmed_of).collect();
    let req5 = make_req(
        &handle,
        "op-5",
        &router_id,
        Some(matter.id.clone()),
        scope.clone(),
        "汇总五条",
        five_refs,
    );
    let out5 = rt
        .block_on(handle.run_isolated_memory_qa(&memory, req5))
        .expect("5 items ok");
    assert_eq!(out5.answer, "ANSWER_FIVE_8802");

    // 6 items -> rejected, 0 extra POST.
    let six_refs: Vec<_> = items.iter().map(confirmed_of).collect();
    let err6 = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-6",
                &router_id,
                Some(matter.id.clone()),
                scope.clone(),
                "六条",
                six_refs,
            ),
        ))
        .expect_err("6 items rejected");
    assert!(matches!(err6, IsolatedQaError::NotSent { .. }), "{err6:?}");

    // Duplicate item_id -> rejected, 0 extra POST.
    let err_dup_item = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-dup-item",
                &router_id,
                Some(matter.id.clone()),
                scope.clone(),
                "重复",
                vec![confirmed_of(&items[0]), confirmed_of(&items[0])],
            ),
        ))
        .expect_err("dup item rejected");
    assert!(
        matches!(err_dup_item, IsolatedQaError::NotSent { .. }),
        "{err_dup_item:?}"
    );

    // Worker session -> rejected, 0 extra POST.
    let mut no_ws = None;
    let worker_id = handle
        .inner
        .create_session_with_role_inner(
            SessionOrigin::Home,
            &mut no_ws,
            true,
            SessionRole::Worker,
            Some(router_id.clone()),
            WorkAccessMode::ReadOnly,
        )
        .expect("worker");
    let err_worker = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-worker",
                &worker_id,
                None,
                DialogueScope::Global,
                "worker ask",
                vec![confirmed_of(&items[0])],
            ),
        ))
        .expect_err("worker rejected");
    assert!(
        matches!(err_worker, IsolatedQaError::NotSent { .. }),
        "{err_worker:?}"
    );

    // Restore router active, enqueue a pending followup -> busy, rejected, 0 extra POST.
    *lock(&handle.inner.state.active) = Some(router_id.clone());
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    engine
        .enqueue_router_followup(
            &router_id,
            PendingRouterFollowup {
                submission_id: "submission-queued-1".to_owned(),
                text: "queued".to_owned(),
                reply_to_object_id: None,
                created_at_ms: 1,
                submission: None,
                turn_scope: Some(flowy_agent_core::TurnScope::home()),
            },
            4,
        )
        .expect("enqueue followup");
    let err_queued = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-queued",
                &router_id,
                Some(matter.id.clone()),
                scope,
                "while queued",
                vec![confirmed_of(&items[0])],
            ),
        ))
        .expect_err("pending followup rejected");
    assert!(
        matches!(err_queued, IsolatedQaError::NotSent { .. }),
        "{err_queued:?}"
    );
    let _ = engine.remove_router_followup(&router_id, "submission-queued-1");

    // Verify exact 2 POSTs total, static system prefix identical, order preserved, no excerpt/tools.
    assert_eq!(count.load(Ordering::SeqCst), 2);
    let captured = posts.lock().expect("lock").clone();
    assert!(
        captured[0]
            .head
            .starts_with("POST /v1/chat/completions HTTP/1.1")
    );
    assert!(
        !captured[0]
            .body
            .contains("DM22F_EXCERPT_MUST_NEVER_LEAVE_LOCAL_9901"),
        "DM-22f: source_excerpt must NEVER enter outbound isolated Q&A POST"
    );
    let j1: Value = serde_json::from_str(&captured[0].body).expect("j1");
    let j5: Value = serde_json::from_str(&captured[1].body).expect("j5");
    assert_eq!(j1["messages"][0]["content"], j5["messages"][0]["content"]);
    assert!(j1.get("tools").is_none());
    assert!(j5.get("tools").is_none());
    let u5 = j5["messages"][1]["content"].as_str().expect("u5 str");
    let pos5 = u5.find("ITEM_5_CANARY").expect("5");
    let pos4 = u5.find("ITEM_4_CANARY").expect("4");
    let pos1 = u5.find("ITEM_1_CANARY").expect("1");
    assert!(
        pos5 < pos4 && pos4 < pos1,
        "order must match confirmed list"
    );

    // Verify usage rows recorded as Answered (2 for item 0, 1 for items 1..5).
    let ms = ManageScope::Matter {
        matter_id: matter.id,
    };
    assert_eq!(
        usage_outcomes(&rt, &memory, ms.clone(), &items[0].id),
        vec![MemoryUsageOutcome::Answered, MemoryUsageOutcome::Answered]
    );
    assert_eq!(
        usage_outcomes(&rt, &memory, ms, &items[4].id),
        vec![MemoryUsageOutcome::Answered]
    );

    drop(handle);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm19_http_errors_redirects_disconnect_timeout_and_unknown_usage() {
    let root = qa_test_dir("dm19");
    let second = spawn_listener(vec![]);
    let (second_url, second_count) =
        (second.base_url.clone(), Arc::clone(&second.count));
    let redir_loc = format!("Location: {second_url}/chat/completions\r\n");
    let first = spawn_listener(vec![
        MockReply::Status {
            code: 429,
            extra_headers: "Retry-After: 0\r\n".to_owned(),
        },
        MockReply::Status {
            code: 500,
            extra_headers: String::new(),
        },
        MockReply::Status {
            code: 400,
            extra_headers: String::new(),
        },
        MockReply::Status {
            code: 307,
            extra_headers: redir_loc.clone(),
        },
        MockReply::Status {
            code: 308,
            extra_headers: redir_loc,
        },
        MockReply::DropAfterHeaders,
        MockReply::Hang(Duration::from_millis(600)),
    ]);
    let (base_url, first_count) =
        (first.base_url.clone(), Arc::clone(&first.count));

    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), live_cfg(base_url));
    let rt = handle.runtime_handle();
    let item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "t".to_owned(),
            body: "b".to_owned(),
        }))
        .expect("item");
    let router_id = handle.create_router_session().expect("router");

    for (idx, code) in [429, 500, 400, 307, 308].into_iter().enumerate() {
        let mut req = make_req(
            &handle,
            &format!("op-err-{idx}"),
            &router_id,
            None,
            DialogueScope::Global,
            "q",
            vec![confirmed_of(&item)],
        );
        req.timeout = Duration::from_secs(2);
        let err = rt
            .block_on(handle.run_isolated_memory_qa(&memory, req))
            .expect_err("status must reject");
        assert!(
            matches!(err, IsolatedQaError::ProviderRejected { status, .. } if status == code),
            "{err:?}"
        );
    }

    let mut drop_req = make_req(
        &handle,
        "op-drop",
        &router_id,
        None,
        DialogueScope::Global,
        "q",
        vec![confirmed_of(&item)],
    );
    drop_req.timeout = Duration::from_secs(2);
    let err_drop = rt
        .block_on(handle.run_isolated_memory_qa(&memory, drop_req))
        .expect_err("drop -> unknown");
    assert!(
        matches!(err_drop, IsolatedQaError::DeliveryUnknown { .. }),
        "{err_drop:?}"
    );

    let mut timeout_req = make_req(
        &handle,
        "op-timeout",
        &router_id,
        None,
        DialogueScope::Global,
        "q",
        vec![confirmed_of(&item)],
    );
    timeout_req.timeout = Duration::from_millis(200);
    let err_timeout = rt
        .block_on(handle.run_isolated_memory_qa(&memory, timeout_req))
        .expect_err("timeout -> unknown");
    assert!(
        matches!(err_timeout, IsolatedQaError::DeliveryUnknown { .. }),
        "{err_timeout:?}"
    );

    assert_eq!(first_count.load(Ordering::SeqCst), 7);
    assert_eq!(second_count.load(Ordering::SeqCst), 0);
    // Counter-proof: unscripted redirect listener stays alive and counts a direct double POST as 2.
    for _ in 0..2 {
        let mut s = TcpStream::connect(second.addr).expect("connect probe");
        let _ = s.write_all(
            b"POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        );
        let mut sink = [0_u8; 64];
        let _ = s.read(&mut sink);
    }
    assert_eq!(
        second_count.load(Ordering::SeqCst),
        2,
        "persistent redirect listener must catch extra POSTs"
    );

    let outcomes =
        usage_outcomes(&rt, &memory, ManageScope::SelfGlobal, &item.id);
    assert_eq!(outcomes.len(), 7);
    let rejected_n = outcomes
        .iter()
        .filter(|o| **o == MemoryUsageOutcome::Rejected)
        .count();
    let unknown_n = outcomes
        .iter()
        .filter(|o| **o == MemoryUsageOutcome::Unknown)
        .count();
    assert_eq!(rejected_n, 5);
    assert_eq!(unknown_n, 2);

    drop(handle);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm20_four_barrier_races_and_exact_scalar_and_token_budgets() {
    let root = qa_test_dir("dm20");
    let on_recv = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let listener = spawn_listener(vec![
        // For exact 3000-scalar & exact context_window positive check:
        MockReply::Json200("EXACT_3000_OK".to_owned()),
        // For post-dispatch live cancel check (server holds on barrier):
        MockReply::BarrierThenJson200 {
            on_received: Arc::clone(&on_recv),
            release: Arc::clone(&release),
            content: "LATE_AFTER_CANCEL".to_owned(),
        },
    ]);
    let (base_url, count) =
        (listener.base_url.clone(), Arc::clone(&listener.count));
    let mut cfg = live_cfg(base_url.clone());
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), cfg.clone());
    let rt = handle.runtime_handle();
    let clone = memory.clone();
    let router_id = handle.create_router_session().expect("router");

    // 1. before_reserve: mute via clone -> 0 POST.
    let it_br = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "br".to_owned(),
            body: "body".to_owned(),
        }))
        .expect("it_br");
    let b_enter = Arc::new(Barrier::new(2));
    let b_done = Arc::new(Barrier::new(2));
    let h_clone = clone.clone();
    let br_id = it_br.id.clone();
    let rt_bg = rt.clone();
    let (be, bd) = (Arc::clone(&b_enter), Arc::clone(&b_done));
    let t = thread::spawn(move || {
        be.wait();
        let _ = rt_bg.block_on(h_clone.set_item_status(SetItemStatusInput {
            scope: ManageScope::SelfGlobal,
            item_id: br_id,
            expected_rev: 1,
            status: MemoryStatus::Muted,
        }));
        bd.wait();
    });
    let err = rt
        .block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-br",
                &router_id,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_br)],
            ),
            IsolatedQaTestHooks {
                before_reserve: Some(Arc::new(move || {
                    b_enter.wait();
                    b_done.wait();
                })),
                ..Default::default()
            },
        ))
        .expect_err("muted before reserve -> 0 POST");
    t.join().expect("join");
    assert_eq!(err, IsolatedQaError::SelectionChanged);
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // 2. after_reserve: update via clone -> 0 POST, usage settled to NotSent.
    let it_ar = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "ar".to_owned(),
            body: "v1".to_owned(),
        }))
        .expect("it_ar");
    let b_enter = Arc::new(Barrier::new(2));
    let b_done = Arc::new(Barrier::new(2));
    let h_clone = clone.clone();
    let ar_id = it_ar.id.clone();
    let rt_bg = rt.clone();
    let (be, bd) = (Arc::clone(&b_enter), Arc::clone(&b_done));
    let t = thread::spawn(move || {
        be.wait();
        let _ = rt_bg.block_on(h_clone.update_item(UpdateItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: ar_id,
            expected_rev: 1,
            category: MemoryCategory::Fact,
            title: "ar".to_owned(),
            body: "v2".to_owned(),
        }));
        bd.wait();
    });
    let err = rt
        .block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-ar",
                &router_id,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_ar)],
            ),
            IsolatedQaTestHooks {
                after_reserve: Some(Arc::new(move || {
                    b_enter.wait();
                    b_done.wait();
                })),
                ..Default::default()
            },
        ))
        .expect_err("updated after reserve -> 0 POST");
    t.join().expect("join");
    assert_eq!(err, IsolatedQaError::SelectionChanged);
    assert_eq!(count.load(Ordering::SeqCst), 0);
    assert_eq!(
        usage_outcomes(&rt, &memory, ManageScope::SelfGlobal, &it_ar.id),
        vec![MemoryUsageOutcome::NotSent]
    );

    // 3. before_gate: forget via clone right after JSON encoding -> 0 POST, usage cascaded.
    let it_bg = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Redline,
            title: "bg".to_owned(),
            body: "SECRET_BG_9902".to_owned(),
        }))
        .expect("it_bg");
    let b_enter = Arc::new(Barrier::new(2));
    let b_done = Arc::new(Barrier::new(2));
    let h_clone = clone.clone();
    let bg_id = it_bg.id.clone();
    let rt_bg = rt.clone();
    let (be, bd) = (Arc::clone(&b_enter), Arc::clone(&b_done));
    let t = thread::spawn(move || {
        be.wait();
        let _ = rt_bg.block_on(h_clone.forget_item(ForgetItemInput {
            scope: ManageScope::SelfGlobal,
            item_id: bg_id,
            expected_rev: 1,
            include_archived: false,
        }));
        bd.wait();
    });
    let err = rt
        .block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-bg-forget",
                &router_id,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_bg)],
            ),
            IsolatedQaTestHooks {
                before_gate: Some(Arc::new(move || {
                    b_enter.wait();
                    b_done.wait();
                })),
                ..Default::default()
            },
        ))
        .expect_err("forgotten before gate -> 0 POST");
    t.join().expect("join");
    assert_eq!(err, IsolatedQaError::SelectionChanged);
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // 4. before_gate: route switch -> 0 POST.
    let it_rt = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "rt".to_owned(),
            body: "ok".to_owned(),
        }))
        .expect("it_rt");
    handle
        .apply_config_with_route(
            cfg.clone(),
            Some(test_route(&base_url, "k1", "u1")),
        )
        .expect("route 1");
    let router_rt = handle.create_router_session().expect("router_rt");
    let hook_hit = Arc::new(AtomicBool::new(false));
    let hook_hit_c = Arc::clone(&hook_hit);
    let b_enter = Arc::new(Barrier::new(2));
    let b_done = Arc::new(Barrier::new(2));
    let h_handle = handle.clone();
    let cfg_c = cfg.clone();
    let base_c = base_url;
    let (be, bd) = (Arc::clone(&b_enter), Arc::clone(&b_done));
    let t = thread::spawn(move || {
        be.wait();
        let _ = h_handle.apply_config_with_route(
            cfg_c,
            Some(test_route(&base_c, "k2", "u2")),
        );
        bd.wait();
    });
    let err = rt
        .block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-bg-route",
                &router_rt,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_rt)],
            ),
            IsolatedQaTestHooks {
                before_gate: Some(Arc::new(move || {
                    hook_hit_c.store(true, Ordering::SeqCst);
                    b_enter.wait();
                    b_done.wait();
                })),
                ..Default::default()
            },
        ))
        .expect_err("route switch before gate -> 0 POST");
    t.join().expect("join");
    assert!(hook_hit.load(Ordering::SeqCst), "before_gate hook must run");
    assert!(
        matches!(
            err,
            IsolatedQaError::NotSent {
                reason: "epoch_or_route_changed",
                ..
            }
        ),
        "{err:?}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // Confirm route on a fresh router session for the remaining boundary tests.
    let router2 = handle.create_router_session().expect("router2");

    // 5. 3000 vs 3001 Unicode scalars (CJK multibyte) + exact context_window vs -1.
    let probe_item = MemoryItem {
        id: "probe".to_owned(),
        subject_id: SELF_SUBJECT_ID.to_owned(),
        subject_kind: SubjectKind::SelfSubject,
        subject_name: "我".to_owned(),
        matter_id: None,
        category: MemoryCategory::Note,
        title: "T".to_owned(),
        body: String::new(),
        status: MemoryStatus::Active,
        row_rev: 1,
        created_at_ms: 0,
        updated_at_ms: 0,
    };
    let overhead = count_isolated_qa_memory_chars(&[probe_item]);
    let exact_body: String =
        "测".repeat(MAX_ISOLATED_QA_MEMORY_CHARS - overhead);
    let over_body: String =
        "测".repeat(MAX_ISOLATED_QA_MEMORY_CHARS - overhead + 1);
    let it_3001 = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "T".to_owned(),
            body: over_body,
        }))
        .expect("it_3001");
    let err_3001 = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-3001",
                &router2,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_3001)],
            ),
        ))
        .expect_err("3001 must reject");
    assert!(
        matches!(
            err_3001,
            IsolatedQaError::MemoryBudgetExceeded {
                chars: 3001,
                limit: 3000
            }
        ),
        "{err_3001:?}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);

    let it_3000 = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "T".to_owned(),
            body: exact_body,
        }))
        .expect("it_3000");
    let rendered =
        render_isolated_qa_memory_block(std::slice::from_ref(&it_3000))
            .expect("3000 valid");
    assert_eq!(rendered.chars().count(), 3_000);
    let (sys_p, user_p) = compose_isolated_qa_prompts("q", &rendered);
    let base_route = crate::handle::prompt_compiler::model_route(&cfg);
    let exact_budget =
        check_isolated_qa_token_budget(sys_p, &user_p, &base_route)
            .expect("estimate");
    let exact_total = exact_budget.total_tokens as u64;

    // context_window == exact_total - 1 -> rejected, 0 POST.
    cfg.context_window = exact_total - 1;
    handle.apply_config(cfg.clone()).expect("apply -1 window");
    let err_ctx = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-ctx-minus1",
                &router2,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_3000)],
            ),
        ))
        .expect_err("ctx -1 must reject");
    assert!(
        matches!(err_ctx, IsolatedQaError::ContextWindowExceeded(_)),
        "{err_ctx:?}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0);

    // context_window == exact_total -> succeeds, 1 POST!
    cfg.context_window = exact_total;
    handle.apply_config(cfg).expect("apply exact window");
    let ok_exact = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-ctx-exact",
                &router2,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_3000)],
            ),
        ))
        .expect("exact 3000 + exact window must succeed");
    assert_eq!(ok_exact.answer, "EXACT_3000_OK");
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // 6. after_gate / live post-dispatch cancel -> 1 POST, CancelledAfterDispatch, usage stays Unknown.
    let it_post = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Note,
            title: "post".to_owned(),
            body: "live".to_owned(),
        }))
        .expect("it_post");
    let h_handle = handle.clone();
    let cancel_thread = thread::spawn(move || {
        on_recv.wait();
        assert!(h_handle.cancel_isolated_memory_qa());
        release.wait();
    });
    let err_post = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-after-gate",
                &router2,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&it_post)],
            ),
        ))
        .expect_err("cancelled after dispatch");
    cancel_thread.join().expect("join cancel");
    assert!(
        matches!(err_post, IsolatedQaError::CancelledAfterDispatch { .. }),
        "{err_post:?}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 2);
    assert_eq!(
        usage_outcomes(&rt, &memory, ManageScope::SelfGlobal, &it_post.id),
        vec![MemoryUsageOutcome::Unknown]
    );

    drop(handle);
    drop(clone);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm21_echoed_canary_never_persists_in_history_and_forget_cascades_usage() {
    let root = qa_test_dir("dm21");
    let mem_canary = "DM21_MEM_CANARY_7741";
    let q_canary = "DM21_QUESTION_CANARY_7742";
    let reply_canary = format!("ECHOED_{mem_canary}_{q_canary}_7743");
    let listener =
        spawn_listener(vec![MockReply::Json200(reply_canary.clone())]);
    let (base_url, count) =
        (listener.base_url.clone(), Arc::clone(&listener.count));

    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(root.clone(), live_cfg(base_url));
    let rt = handle.runtime_handle();

    let item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "隔离测试".to_owned(),
            body: mem_canary.to_owned(),
        }))
        .expect("item");
    let router_id = handle.create_router_session().expect("router");

    let out = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-dm21",
                &router_id,
                None,
                DialogueScope::Global,
                q_canary,
                vec![confirmed_of(&item)],
            ),
        ))
        .expect("dm21 ok");
    assert_eq!(out.answer, reply_canary);
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // H1 windowed history & summary must never contain isolated Q&A, and paging emits 0 POSTs.
    for (seq, dir) in [
        (1, ChatHistoryDirection::Latest),
        (
            2,
            ChatHistoryDirection::Before(ChatHistoryAnchor::TurnIndex(0)),
        ),
    ] {
        let win = handle.chat_history_window(&ChatHistoryWindowRequest {
            session_id: router_id.clone(),
            view_instance: 1,
            request_seq: seq,
            direction: dir,
            max_turns: 20,
            max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
            known_revision: None,
            known_summary_revision: None,
        });
        assert_eq!(win.total_turns, 0, "isolated Q&A must not add H1 turns");
        assert_eq!(win.total_source_lines, 0);
        assert!(win.history.rows.is_empty(), "{:?}", win.history.rows);
        assert!(
            win.summary.as_ref().is_none_or(|s| {
                s.lines.is_empty() && s.recent_sent_prompts.is_empty()
            }),
            "isolated Q&A must not enter H1 sparse summary"
        );
    }
    assert_eq!(
        count.load(Ordering::SeqCst),
        1,
        "H1 paging must emit 0 POSTs"
    );

    // Zero messages written into live projection or Engine session record.
    let lines = handle.session_lines(&router_id);
    assert!(lines.is_empty(), "{lines:?}");
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    assert!(
        engine
            .with_session(&router_id, |rec| rec.messages.is_empty()
                && rec.pending_router_followups.is_empty())
            .unwrap_or(false)
    );
    let visible = handle.visible_acceptances();
    assert!(visible.is_empty(), "{visible:?}");

    // Forget cascades memory_usage; late settle updates 0 rows.
    rt.block_on(memory.forget_item(ForgetItemInput {
        scope: ManageScope::SelfGlobal,
        item_id: item.id.clone(),
        expected_rev: 1,
        include_archived: false,
    }))
    .expect("forget");
    let late = rt
        .block_on(memory.settle_memory_usage(SettleUsageInput {
            item_ids: vec![item.id],
            turn_id: out.turn_id,
            session_id: router_id.clone(),
            outcome: MemoryUsageOutcome::Answered,
        }))
        .expect("late settle");
    assert_eq!(late, 0);

    // Drop & restart: walk EVERY file under `root` (including memory.sqlite, -wal, runtime.sqlite).
    drop(engine);
    drop(handle);
    drop(memory);
    fn walk_assert_clean(dir: &std::path::Path, needles: &[&str]) {
        for entry in std::fs::read_dir(dir).expect("read_dir").flatten() {
            let p = entry.path();
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                walk_assert_clean(&p, needles);
            } else {
                let bytes = std::fs::read(&p).expect("read file");
                for needle in needles {
                    assert!(
                        !bytes
                            .windows(needle.len())
                            .any(|w| w == needle.as_bytes()),
                        "canary {needle} leaked into {}",
                        p.display()
                    );
                }
            }
        }
    }
    walk_assert_clean(&root, &[mem_canary, q_canary, "7743"]);

    let restarted =
        AgentHandle::with_config(root.clone(), LlmConfig::default());
    let restarted_lines = restarted.session_lines(&router_id);
    assert!(restarted_lines.is_empty(), "{restarted_lines:?}");
    let restarted_win =
        restarted.chat_history_window(&ChatHistoryWindowRequest {
            session_id: router_id,
            view_instance: 1,
            request_seq: 1,
            direction: ChatHistoryDirection::Latest,
            max_turns: 20,
            max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
            known_revision: None,
            known_summary_revision: None,
        });
    assert_eq!(restarted_win.total_turns, 0);
    drop(restarted);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn dm18_dm20_dm21_extended_guards_after_gate_forget_and_followup() {
    let root = qa_test_dir("ext-l2");
    let inflight_recv = Arc::new(Barrier::new(2));
    let inflight_release = Arc::new(Barrier::new(2));
    let listener = spawn_listener(vec![
        MockReply::BarrierThenJson200 {
            on_received: Arc::clone(&inflight_recv),
            release: Arc::clone(&inflight_release),
            content: "ECHO_EXT_ANS_5519".to_owned(),
        },
        MockReply::Sse200("ORDINARY_REPLY_OK".to_owned()),
    ]);
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory");
    let handle = AgentHandle::with_config(
        root.clone(),
        live_cfg(listener.base_url.clone()),
    );
    let rt = handle.runtime_handle();

    let matter_a = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾甲".to_owned(),
            contact_org: None,
        }))
        .expect("matter A");
    let matter_b = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾乙".to_owned(),
            contact_org: None,
        }))
        .expect("matter B");
    let matter_arch = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "已归档事项".to_owned(),
            contact_org: None,
        }))
        .expect("matter arch");
    let arch_id = matter_arch.id;
    let global_item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "全局金丝雀".to_owned(),
            body: "EXT_GLOBAL_MEM_5517".to_owned(),
        }))
        .expect("global item");
    let inflight_item = rt
        .block_on(memory.create_item(CreateItemInput {
            subject_id: SELF_SUBJECT_ID.to_owned(),
            matter_id: None,
            category: MemoryCategory::Fact,
            title: "在途遗忘".to_owned(),
            body: "EXT_INFLIGHT_MEM_5518".to_owned(),
        }))
        .expect("inflight item");

    let router = handle.create_router_session().expect("router");
    // Keep the automatic title request out of the paging POST count.
    handle.rename_session(&router, "Paging test").unwrap();
    let other_router = handle.create_router_session().expect("other router");
    *lock(&handle.inner.state.active) = Some(router.clone());

    // 1. Pre-spawn sync arm + cancel before first Tokio poll -> 0 POST.
    let permit = handle
        .arm_isolated_memory_qa("op-prespawn-cancel", &router)
        .expect("arm");
    assert!(handle.cancel_isolated_memory_qa());
    let err_pre = rt
        .block_on(handle.run_isolated_memory_qa_armed(
            permit,
            &memory,
            make_req(
                &handle,
                "op-prespawn-cancel",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        ))
        .expect_err("cancelled before start");
    assert!(
        matches!(
            err_pre,
            IsolatedQaError::NotSent {
                reason: "cancelled_before_start",
                ..
            }
        ),
        "{err_pre:?}"
    );

    // 2. Concurrent AlreadyInFlight while another permit is armed -> 0 POST.
    let held = handle
        .arm_isolated_memory_qa("op-held", &router)
        .expect("arm held");
    let err_busy = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-second",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        ))
        .expect_err("already in flight");
    assert!(
        matches!(err_busy, IsolatedQaError::AlreadyInFlight),
        "{err_busy:?}"
    );
    drop(held);

    // 3. Non-active session & destination mismatch & Standard role -> 0 POST.
    let err_inactive = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-inactive",
                &other_router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        ))
        .expect_err("inactive rejected");
    assert!(matches!(err_inactive, IsolatedQaError::NotSent { .. }));

    let mut bad_dest = make_req(
        &handle,
        "op-bad-dest",
        &router,
        None,
        DialogueScope::Global,
        "q",
        vec![confirmed_of(&global_item)],
    );
    bad_dest.expected_destination.model = "other-model".to_owned();
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa(&memory, bad_dest)),
        Err(IsolatedQaError::NotSent {
            reason: "destination_changed",
            ..
        })
    ));

    let mut no_ws = None;
    let std_sid = handle
        .inner
        .create_session_with_role_inner(
            SessionOrigin::Home,
            &mut no_ws,
            true,
            SessionRole::Standard,
            None,
            WorkAccessMode::ReadOnly,
        )
        .expect("standard");
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-std",
                &std_sid,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        )),
        Err(IsolatedQaError::NotSent {
            reason: "not_router_root",
            ..
        })
    ));

    // 4. Root pending card & active/pending child Worker -> 0 POST.
    *lock(&handle.inner.state.active) = Some(router.clone());
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    let mk_card = |id: &str| PendingCard::ToolApproval {
        card_id: id.to_owned(),
        created_at_ms: 1,
        tool_name: "shell".to_owned(),
        target_summary: "ls".to_owned(),
        args_hash: "h".to_owned(),
        risk_reason: "r".to_owned(),
        command_preview: "ls".to_owned(),
    };
    engine
        .park_pending_card(&router, mk_card("c-root"), None)
        .expect("park root card");
    let err_root = rt.block_on(handle.run_isolated_memory_qa(
        &memory,
        make_req(
            &handle,
            "op-root-card",
            &router,
            None,
            DialogueScope::Global,
            "q",
            vec![confirmed_of(&global_item)],
        ),
    ));
    assert!(
        matches!(
            err_root,
            Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_session_not_idle",
                reason: "pending_cards" | "session_busy_state",
            })
        ),
        "{err_root:?}"
    );
    engine
        .clear_pending_cards(&router, flowy_agent_core::TurnState::Idle)
        .expect("clear root card");

    let worker = handle
        .inner
        .create_session_with_role_inner(
            SessionOrigin::Home,
            &mut no_ws,
            false,
            SessionRole::Worker,
            Some(router.clone()),
            WorkAccessMode::ReadOnly,
        )
        .expect("child worker");
    engine
        .park_pending_card(&worker, mk_card("c-child"), None)
        .expect("park child card");
    let err_child = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-child-card",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        ))
        .expect_err("child pending card rejected");
    assert!(
        matches!(err_child, IsolatedQaError::NotSent { .. }),
        "{err_child:?}"
    );
    engine
        .clear_pending_cards(&worker, flowy_agent_core::TurnState::Idle)
        .expect("clear child card");
    lock(&handle.inner.state.live)
        .get_mut(&worker)
        .expect("worker live")
        .status = TurnStatus::Running;
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-child-busy",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
        )),
        Err(IsolatedQaError::NotSent {
            reason: "active_child_worker",
            ..
        })
    ));
    lock(&handle.inner.state.live)
        .get_mut(&worker)
        .expect("worker live")
        .status = TurnStatus::Idle;
    drop(engine);

    // 5. MatterAndGlobal with global-only item after archiving matter_arch -> 0 POST.
    rt.block_on(handle.bind_session_matter(
        &memory,
        &router,
        Some(arch_id.clone()),
    ))
    .expect("bind arch");
    rt.block_on(memory.archive_subject(arch_id.clone(), 1))
        .expect("archive matter");
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-archived-matter",
                &router,
                Some(arch_id.clone()),
                DialogueScope::MatterAndGlobal { matter_id: arch_id },
                "q",
                vec![confirmed_of(&global_item)],
            ),
        )),
        Err(IsolatedQaError::NotSent { .. })
    ));

    // 6. Switch matter A -> B after request snapshot -> 0 POST.
    rt.block_on(handle.bind_session_matter(
        &memory,
        &router,
        Some(matter_a.id.clone()),
    ))
    .expect("bind A");
    let req_a = make_req(
        &handle,
        "op-matter-switch",
        &router,
        Some(matter_a.id.clone()),
        DialogueScope::MatterAndGlobal {
            matter_id: matter_a.id,
        },
        "q",
        vec![confirmed_of(&global_item)],
    );
    rt.block_on(handle.bind_session_matter(
        &memory,
        &router,
        Some(matter_b.id),
    ))
    .expect("bind B");
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa(&memory, req_a)),
        Err(IsolatedQaError::NotSent {
            reason: "matter_changed",
            ..
        })
    ));
    rt.block_on(handle.bind_session_matter(&memory, &router, None))
        .expect("unbind");

    // 7. before_gate host cancel & before_gate api_key change -> 0 POST.
    let h_cancel = handle.clone();
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-bg-cancel",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
            IsolatedQaTestHooks {
                before_gate: Some(Arc::new(move || {
                    assert!(h_cancel.cancel_isolated_memory_qa());
                })),
                ..Default::default()
            },
        )),
        Err(IsolatedQaError::NotSent {
            reason: "cancelled",
            ..
        })
    ));
    let h_key = handle.clone();
    assert!(matches!(
        rt.block_on(handle.run_isolated_memory_qa_with_hooks(
            &memory,
            make_req(
                &handle,
                "op-bg-key",
                &router,
                None,
                DialogueScope::Global,
                "q",
                vec![confirmed_of(&global_item)],
            ),
            IsolatedQaTestHooks {
                before_gate: Some(Arc::new(move || {
                    let mut next = h_key.current_config();
                    next.api_key = Some("rotated-secret-key".to_owned());
                    let _ = h_key.apply_config(next);
                })),
                ..Default::default()
            },
        )),
        Err(IsolatedQaError::NotSent {
            reason: "credential_changed",
            ..
        })
    ));
    assert_eq!(listener.count.load(Ordering::SeqCst), 0);

    // 8. hooks.after_gate barrier cancel on dedicated listener -> CancelledAfterDispatch, Unknown.
    let ag_listener =
        spawn_listener(vec![MockReply::Json200("AFTER_GATE_OK".to_owned())]);
    handle
        .apply_config(live_cfg(ag_listener.base_url.clone()))
        .expect("switch to ag_listener");
    let h_after = handle.clone();
    let ag_res = rt.block_on(handle.run_isolated_memory_qa_with_hooks(
        &memory,
        make_req(
            &handle,
            "op-after-gate-hook",
            &router,
            None,
            DialogueScope::Global,
            "q",
            vec![confirmed_of(&global_item)],
        ),
        IsolatedQaTestHooks {
            after_gate: Some(Arc::new(move || {
                assert!(h_after.cancel_isolated_memory_qa());
            })),
            ..Default::default()
        },
    ));
    assert!(
        matches!(ag_res, Err(IsolatedQaError::CancelledAfterDispatch { .. })),
        "{ag_res:?}"
    );
    assert!(ag_listener.count.load(Ordering::SeqCst) <= 1);
    assert_eq!(
        usage_outcomes(&rt, &memory, ManageScope::SelfGlobal, &global_item.id)
            .first()
            .copied(),
        Some(MemoryUsageOutcome::Unknown)
    );
    handle
        .apply_config(live_cfg(listener.base_url.clone()))
        .expect("restore main listener");

    // 9. In-flight forget while server blocks on BarrierThenJson200 -> 0 UPSERT on settle.
    let mem_clone = memory.clone();
    let forget_id = inflight_item.id.clone();
    let rt_clone = rt.clone();
    let forget_thread = thread::spawn(move || {
        inflight_recv.wait();
        rt_clone
            .block_on(mem_clone.forget_item(ForgetItemInput {
                scope: ManageScope::SelfGlobal,
                item_id: forget_id,
                expected_rev: 1,
                include_archived: false,
            }))
            .expect("in-flight forget");
        inflight_release.wait();
    });
    let ok_inflight = rt
        .block_on(handle.run_isolated_memory_qa(
            &memory,
            make_req(
                &handle,
                "op-inflight-forget",
                &router,
                None,
                DialogueScope::Global,
                "EXT_INFLIGHT_Q_5520",
                vec![confirmed_of(&inflight_item)],
            ),
        ))
        .expect("inflight ok");
    forget_thread.join().expect("join forget");
    assert_eq!(ok_inflight.answer, "ECHO_EXT_ANS_5519");
    let g = memory.current_query_generation();
    let usage_after_forget = rt.block_on(memory.list_manage_item_usage(
        ManageScope::SelfGlobal,
        inflight_item.id,
        true,
        g,
    ));
    assert!(
        match usage_after_forget {
            Err(MemoryError::NotFound) => true,
            Ok(ScopedReadOutcome::Fresh { ref value, .. }) => value.is_empty(),
            _ => false,
        },
        "late settle must not UPSERT forgotten item usage: {usage_after_forget:?}"
    );

    // 10. Ordinary follow-up POST on same session must contain zero isolated Q&A canaries.
    let posts_before = listener.count.load(Ordering::SeqCst);
    let gen0 = handle.context_generation();
    handle
        .submit_router_direct_submission_if_active(
            0x9999_0001,
            PromptSubmission {
                text: "普通续聊问候".to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            None,
            Some(&router),
            gen0,
            None,
        )
        .expect("submit ordinary");
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        if listener.count.load(Ordering::SeqCst) > posts_before
            && !handle.session_status(&router).is_busy()
        {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let all_posts = listener.posts.lock().expect("lock posts").clone();
    assert!(
        all_posts.len() > posts_before,
        "expected ordinary follow-up POST"
    );
    assert_eq!(all_posts.len(), posts_before + 1);
    let ord_body = &all_posts[posts_before].body;
    assert!(ord_body.contains("普通续聊问候"));
    for needle in [
        "EXT_GLOBAL_MEM_5517",
        "EXT_INFLIGHT_MEM_5518",
        "ECHO_EXT_ANS_5519",
        "EXT_INFLIGHT_Q_5520",
    ] {
        assert!(
            !ord_body.contains(needle),
            "ordinary follow-up POST leaked isolated canary {needle}"
        );
    }
    let posts_after_ord = all_posts.len();
    let win_ord = handle.chat_history_window(&ChatHistoryWindowRequest {
        session_id: router,
        view_instance: 1,
        request_seq: 1,
        direction: ChatHistoryDirection::Latest,
        max_turns: 1,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    });
    assert_eq!(
        listener.count.load(Ordering::SeqCst),
        posts_after_ord,
        "H1 paging after isolated Q&A must emit 0 POSTs"
    );
    let win_dump = format!("{:?} {:?}", win_ord.history.rows, win_ord.summary);
    for needle in [
        "EXT_GLOBAL_MEM_5517",
        "EXT_INFLIGHT_MEM_5518",
        "ECHO_EXT_ANS_5519",
        "EXT_INFLIGHT_Q_5520",
    ] {
        assert!(
            !win_dump.contains(needle),
            "H1 window/summary leaked isolated canary {needle}"
        );
    }

    drop(handle);
    drop(memory);
    let _ = std::fs::remove_dir_all(&root);
}
