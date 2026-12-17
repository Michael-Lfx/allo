use std::collections::VecDeque;
use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use super::fast_lane::build_router_dynamic_context_tail;
use super::space_state;
use crate::LlmConfig;
use crate::handle::{
    AgentHandle, FoldSectionOutcome, RouterTurnSubmissionContext, lock,
};

#[derive(Clone, Debug)]
struct CapturedPost {
    body: String,
}

struct LoopbackListener {
    base_url: String,
    count: Arc<AtomicUsize>,
    posts: Arc<Mutex<Vec<CapturedPost>>>,
    stop: Arc<AtomicBool>,
    addr: SocketAddr,
}

impl Drop for LoopbackListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
    }
}

fn read_http_post(stream: &mut TcpStream) -> Option<CapturedPost> {
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set read timeout");
    let mut buf = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buf[..header_end]);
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
        let n = stream.read(&mut chunk).unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let body_end = buf.len().min(header_end.saturating_add(content_len));
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    Some(CapturedPost { body })
}

fn spawn_sse_listener(replies: Vec<&'static str>) -> LoopbackListener {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
    let addr = listener.local_addr().expect("local_addr");
    let count = Arc::new(AtomicUsize::new(0));
    let posts = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let count_c = Arc::clone(&count);
    let posts_c = Arc::clone(&posts);
    let stop_c = Arc::clone(&stop);
    let mut queue: VecDeque<&'static str> = VecDeque::from(replies);
    thread::spawn(move || {
        while let Ok((mut stream, _)) = listener.accept() {
            if stop_c.load(Ordering::SeqCst) {
                break;
            }
            let Some(post) = read_http_post(&mut stream) else {
                continue;
            };
            // Push body BEFORE incrementing count for zero-gap happens-before.
            posts_c.lock().expect("lock posts").push(post);
            count_c.fetch_add(1, Ordering::SeqCst);
            if let Some(content) = queue.pop_front() {
                let body = format!(
                    "data: {}\n\ndata: [DONE]\n\n",
                    serde_json::json!({
                        "id": "chatcmpl-r07",
                        "object": "chat.completion.chunk",
                        "choices": [{
                            "index": 0,
                            "delta": { "role": "assistant", "content": content },
                            "finish_reason": "stop"
                        }]
                    })
                );
                let raw = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(raw.as_bytes());
                let _ = stream.flush();
            } else {
                let _ = stream.write_all(
                    b"HTTP/1.1 500 Unexpected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
                let _ = stream.flush();
            }
        }
    });
    LoopbackListener {
        base_url: format!("http://{addr}/v1"),
        count,
        posts,
        stop,
        addr,
    }
}

fn live_cfg(base_url: String) -> LlmConfig {
    LlmConfig {
        api_key: Some("r07-test-key".to_owned()),
        base_url,
        model: "r07-test-model".to_owned(),
        provider: "openai".to_owned(),
        context_window: 0,
        max_tokens: 128,
        supports_vision: Some(false),
    }
}

fn unique_loopback_dir(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!(
        "flowy-r07-loopback-{tag}-{}-{nanos}-{seq}",
        std::process::id()
    ));
    let _ = flowy_core::fs::remove_dir_all(&dir);
    flowy_core::fs::create_dir_all(&dir).expect("create loopback dir");
    dir
}

fn wait_turn_settled(
    handle: &AgentHandle,
    listener: &LoopbackListener,
    session_id: &str,
    posts_before: usize,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut settled = false;
    while Instant::now() < deadline {
        let saw_post = listener.count.load(Ordering::SeqCst) > posts_before;
        let (live_busy, title_in_flight) = lock(&handle.inner.state.live)
            .get(session_id)
            .map_or((false, false), |s| {
                (s.status.is_busy(), s.auto_title_in_flight)
            });
        let engine_busy = lock(&handle.inner.engine)
            .clone()
            .is_some_and(|eng| eng.is_active(session_id));
        if saw_post && !live_busy && !title_in_flight && !engine_busy {
            settled = true;
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        settled,
        "timed out waiting for loopback turn to settle (posts_before={posts_before}, now={})",
        listener.count.load(Ordering::SeqCst)
    );
    let posts = listener.posts.lock().expect("lock posts");
    assert_eq!(
        posts.len(),
        posts_before + 1,
        "expected exactly 1 outbound POST for this turn"
    );
    posts[posts_before].body.clone()
}

fn disk_history_contains(
    handle: &AgentHandle,
    session_id: &str,
    needle: &str,
) -> bool {
    lock(&handle.inner.engine)
        .clone()
        .and_then(|eng| {
            eng.with_session(session_id, |rec| {
                rec.messages.iter().any(|msg| msg.text().contains(needle))
            })
        })
        .unwrap_or(false)
}

fn fold_doc_bytes(root_id: &str, end_turn_id: &str) -> Vec<u8> {
    let mut folds = serde_json::Map::new();
    folds.insert(
        root_id.to_owned(),
        serde_json::json!({
            "boundaries": [{
                "end_turn_id": end_turn_id,
                "end_turn_index": 0,
                "created_at_ms": 1
            }]
        }),
    );
    serde_json::to_vec(&serde_json::json!({
        "schema_version": 1,
        "min_reader_version": 1,
        "primary_router_id": root_id,
        "folds": folds
    }))
    .unwrap()
}

#[test]
fn r07_loopback_fold_restart_missing_boundary_and_corrupt_state_fail_closed() {
    let canary_u1 = "FOLDED_CANARY_U1_9911";
    let dir = unique_loopback_dir("all");
    let listener = spawn_sse_listener(vec![
        "REPLY_ONE",
        "REPLY_TWO",
        "REPLY_THREE",
        "REPLY_FOUR",
        "REPLY_FIVE",
    ]);

    let handle = AgentHandle::with_config(
        dir.clone(),
        live_cfg(listener.base_url.clone()),
    );
    handle
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    let root_id = handle.ensure_primary_router_session().unwrap();
    // Pre-title so background sidecar generate_title never fires an extra POST.
    handle.rename_session(&root_id, "R07 Loopback").unwrap();

    // (a) Send u1 containing canary, fold u1, send u2 -> 0 canary in u2 POST.
    let before_1 = listener.count.load(Ordering::SeqCst);
    let gen_1 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xA701,
            &format!("first turn {canary_u1}"),
            Some(&root_id),
            gen_1,
            None,
        )
        .expect("submit u1");
    let body_1 = wait_turn_settled(&handle, &listener, &root_id, before_1);
    assert!(body_1.contains(canary_u1));

    let fold_outcome = handle.request_fold_section(&root_id).expect("fold u1");
    assert!(matches!(fold_outcome, FoldSectionOutcome::Folded { .. }));

    let before_2 = listener.count.load(Ordering::SeqCst);
    let gen_2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0xA702,
            "PROMPT_U2_FRESH",
            Some(&root_id),
            gen_2,
            None,
        )
        .expect("submit u2");
    let body_2 = wait_turn_settled(&handle, &listener, &root_id, before_2);
    assert!(body_2.contains("PROMPT_U2_FRESH"));
    assert!(
        !body_2.contains(canary_u1),
        "folded u1 canary leaked into u2 outbound POST: {body_2}"
    );
    assert!(disk_history_contains(&handle, &root_id, canary_u1));

    // (b) Restart AgentHandle on same store root, send u3 -> still 0 canary.
    drop(handle);
    let restarted = AgentHandle::with_config(
        dir.clone(),
        live_cfg(listener.base_url.clone()),
    );
    restarted
        .inner
        .state
        .autonomous_drain
        .store(false, Ordering::Release);
    assert_eq!(restarted.fold_state(&root_id).boundaries.len(), 1);

    let before_3 = listener.count.load(Ordering::SeqCst);
    let gen_3 = restarted.context_generation();
    restarted
        .submit_primary_router_chat_if_active(
            0xA703,
            "PROMPT_U3_AFTER_RESTART",
            Some(&root_id),
            gen_3,
            None,
        )
        .expect("submit u3 after restart");
    let body_3 = wait_turn_settled(&restarted, &listener, &root_id, before_3);
    assert!(body_3.contains("PROMPT_U3_AFTER_RESTART"));
    assert!(body_3.contains("PROMPT_U2_FRESH"));
    assert!(
        !body_3.contains(canary_u1),
        "folded u1 canary leaked after restart: {body_3}"
    );
    assert!(disk_history_contains(&restarted, &root_id, canary_u1));

    // (c) Boundary pointing to missing/cropped ID or synthetic `turn:0` fails
    // closed (empty prior slice): 0 prior canaries/prompts leaked, disk intact.
    let state_path = space_state::space_state_path(&dir);
    flowy_core::fs::write(
        &state_path,
        fold_doc_bytes(&root_id, "missing-cropped-u1-id"),
    )
    .unwrap();

    let before_4 = listener.count.load(Ordering::SeqCst);
    let gen_4 = restarted.context_generation();
    restarted
        .submit_primary_router_chat_if_active(
            0xA704,
            "PROMPT_U4_MISSING_BOUNDARY",
            Some(&root_id),
            gen_4,
            None,
        )
        .expect("submit u4 with missing boundary");
    let body_4 = wait_turn_settled(&restarted, &listener, &root_id, before_4);
    assert!(body_4.contains("PROMPT_U4_MISSING_BOUNDARY"));
    assert!(!body_4.contains(canary_u1));
    assert!(!body_4.contains("PROMPT_U2_FRESH"));
    assert!(!body_4.contains("PROMPT_U3_AFTER_RESTART"));
    assert!(disk_history_contains(&restarted, &root_id, canary_u1));

    flowy_core::fs::write(&state_path, fold_doc_bytes(&root_id, "turn:0"))
        .unwrap();
    let before_5 = listener.count.load(Ordering::SeqCst);
    let gen_5 = restarted.context_generation();
    restarted
        .submit_primary_router_chat_if_active(
            0xA705,
            "PROMPT_U5_SYNTHETIC_BOUNDARY",
            Some(&root_id),
            gen_5,
            None,
        )
        .expect("submit u5 with synthetic turn:0 boundary");
    let body_5 = wait_turn_settled(&restarted, &listener, &root_id, before_5);
    assert!(body_5.contains("PROMPT_U5_SYNTHETIC_BOUNDARY"));
    assert!(!body_5.contains(canary_u1));
    assert!(!body_5.contains("PROMPT_U4_MISSING_BOUNDARY"));

    // (d) Corrupt JSON, future min_reader_version=99, and blank end_turn_id
    // reject outbound sends outright (0 HTTP POSTs, file untouched, history intact).
    let blank_id_bytes = fold_doc_bytes(&root_id, "   ");
    let invalid_cases: [(&str, u128, Vec<u8>); 3] = [
        ("corrupt-json", 0xA706, b"{not-valid-json".to_vec()),
        (
            "future-version",
            0xA707,
            br#"{"schema_version":99,"min_reader_version":99}"#.to_vec(),
        ),
        ("blank-end-turn-id", 0xA708, blank_id_bytes),
    ];
    for (label, sub_id, payload) in invalid_cases {
        flowy_core::fs::write(&state_path, &payload).unwrap();
        let posts_before = listener.count.load(Ordering::SeqCst);
        let gen_cur = restarted.context_generation();
        let err = restarted.submit_primary_router_chat_if_active(
            sub_id,
            "PROMPT_MUST_NOT_SEND",
            Some(&root_id),
            gen_cur,
            None,
        );
        assert_eq!(
            err,
            Err("notice.session_storage_failed"),
            "case {label} must fail closed"
        );
        thread::sleep(Duration::from_millis(80));
        assert_eq!(
            listener.count.load(Ordering::SeqCst),
            posts_before,
            "case {label} must emit 0 HTTP POSTs"
        );
        assert_eq!(
            flowy_core::fs::read(&state_path).unwrap(),
            payload,
            "case {label} must not overwrite router_space.json"
        );
        assert!(disk_history_contains(&restarted, &root_id, canary_u1));
        let tail = build_router_dynamic_context_tail(
            &restarted.inner,
            &root_id,
            false,
            &RouterTurnSubmissionContext::default(),
        )
        .unwrap_or_default();
        assert!(
            tail.contains("[FoldedHistoryBoundary: unavailable"),
            "case {label} must not treat unreadable router_space.json as 0 boundaries: {tail}"
        );
        assert!(!tail.contains(canary_u1));
    }

    drop(restarted);
    let _ = flowy_core::fs::remove_dir_all(&dir);
}
