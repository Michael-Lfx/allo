//! FIX-02 cross-OS-process restart verification for durable queued Router
//! follow-ups and per-turn project scope survival.

#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration tests assert loudly"
)]

mod common;

use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use common::{MockReply, PromptGate, RouterMockServer, temp_dir, wait_until};
use flowy_agent::{
    AgentHandle, AgentWorkspace, FollowupScopeBlockReason, FollowupScopeStatus,
    LlmConfig, PromptSubmission, SessionOrigin, SessionRole, TaskTarget,
    TurnScope,
};
use serde_json::json;

const ENV_DATA_ROOT: &str = "FLOWY_FIX02_DATA_ROOT";
const ENV_PROJ_A: &str = "FLOWY_FIX02_PROJ_A";
const ENV_PROJ_B: &str = "FLOWY_FIX02_PROJ_B";
const ENV_BASE_URL: &str = "FLOWY_FIX02_BASE_URL";
const ENV_HOLD_READY: &str = "FLOWY_FIX02_HOLD_READY";

#[test]
#[ignore = "child OS process entrypoint invoked by fix02_queued_followup_preserves_project_b_scope_across_os_process_restart"]
fn fix02_os_restart_child_enqueue_helper() {
    let data_root =
        PathBuf::from(std::env::var(ENV_DATA_ROOT).expect("data root env"));
    let proj_a = PathBuf::from(std::env::var(ENV_PROJ_A).expect("proj a env"));
    let proj_b = PathBuf::from(std::env::var(ENV_PROJ_B).expect("proj b env"));
    let base_url = std::env::var(ENV_BASE_URL).expect("base url env");
    let hold_ready =
        PathBuf::from(std::env::var(ENV_HOLD_READY).expect("hold ready env"));

    let config = LlmConfig {
        base_url,
        api_key: Some("router-kernel-test-token".into()),
        provider: "openai".into(),
        model: "router-test-model".into(),
        ..LlmConfig::default()
    };
    let handle = AgentHandle::with_config(data_root, config);
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }

    let gen1 = handle.context_generation();
    let router_id = handle
        .submit_primary_router_chat_if_active(
            0x0201,
            "hold-turn-1-project-a",
            None,
            gen1,
            Some(AgentWorkspace::for_root(proj_a.clone())),
        )
        .expect("submit turn 1 in Project A");
    wait_until(
        Duration::from_secs(10),
        || flowy_core::fs::exists(&hold_ready).unwrap_or(false),
        "parent mock server observed Turn 1 holding Router busy",
    );

    // Router is genuinely busy on Turn 1; enqueue Turn 2 strictly in Project B.
    let gen2 = handle.context_generation();
    let queued_router = handle
        .submit_primary_router_chat_if_active(
            0x0202,
            "queued-turn-2-project-b",
            Some(&router_id),
            gen2,
            Some(AgentWorkspace::for_root(proj_b)),
        )
        .expect("enqueue busy Router follow-up in Project B");
    assert_eq!(queued_router, router_id);

    let pending = handle.pending_router_followups(&router_id);
    assert_eq!(
        pending.len(),
        1,
        "queued Project B follow-up must be durably persisted before child exits"
    );
    assert_eq!(
        pending[0].submission_id,
        format!("submission-{:032x}", 0x0202_u128)
    );

    // Switch draft/new-session context back to Project A before exiting to
    // prove recovery never reads mutable current-window state.
    handle
        .set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(proj_a)));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: None,
    });

    // Terminate this OS process immediately BEFORE Turn 1 finishes or Turn 2
    // dequeues so zero static in-memory caches (e.g. TURN_WORKSPACE_SCOPES)
    // can survive into the recovery process.
    std::process::exit(0);
}

#[test]
fn fix02_queued_followup_preserves_project_b_scope_across_os_process_restart() {
    let root = temp_dir("fix02-os-restart");
    let data_root = root.join("data");
    let proj_a = root.join("proj-a");
    let proj_b = root.join("proj-b");
    let hold_ready = root.join("turn1-hold-ready.flag");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    let canonical_proj_b =
        flowy_agent::resolve_safe_local_dir(&proj_b).expect("safe proj B dir");

    // Start ONE loopback mock server shared across Child Process 1 and Parent
    // Process 2 so both OS processes hit the exact same service route identity
    // (mirroring a real restart against the same configured endpoint).
    let gate = PromptGate::new();
    let router_dispatch_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let router_calls_c = Arc::clone(&router_dispatch_calls);
    let worker_calls_c = Arc::clone(&worker_calls);
    let hold_ready_c = hold_ready.clone();
    let srv = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            let is_router = req.tool_names.iter().any(|t| t == "dispatch_work");
            if is_router {
                if req.last_tool_result.is_some() {
                    return MockReply::Text("Dispatched Project B work".into());
                }
                if req.last_user.contains("hold-turn-1-project-a") {
                    let _ = std::fs::write(&hold_ready_c, b"held");
                    gate.enter_and_wait("hold-turn-1-project-a");
                    return MockReply::Text("turn 1 done".into());
                }
                if req.last_user.contains("queued-turn-2-project-b") {
                    router_calls_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "call-fix02-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Project B Recovered Task",
                            "brief": "Inspect Project B workspace after OS restart",
                            "mode": "read_write",
                            "request_id": "req-fix02-b"
                        }),
                    )]);
                }
                return MockReply::Text(
                    "Router announcement acknowledged".into(),
                );
            }
            worker_calls_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("Worker inspected Project B cleanly".into())
        }),
    );

    // Step 1: run an independent child OS process that queues Project B while
    // Router is busy, switches UI draft to Project A, and exits before dequeue.
    let current_exe = std::env::current_exe().expect("test binary path");
    let child_output = Command::new(&current_exe)
        .args([
            "--exact",
            "fix02_os_restart_child_enqueue_helper",
            "--ignored",
            "--nocapture",
        ])
        .env(ENV_DATA_ROOT, &data_root)
        .env(ENV_PROJ_A, &proj_a)
        .env(ENV_PROJ_B, &proj_b)
        .env(ENV_BASE_URL, &srv.config().base_url)
        .env(ENV_HOLD_READY, &hold_ready)
        .output()
        .expect("spawn independent child OS process");
    // Release the orphaned child HTTP connection thread on the mock server.
    gate.release_all();
    assert!(
        child_output.status.success(),
        "child OS process must exit 0 after persisting queued Project B message.\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&child_output.stdout),
        String::from_utf8_lossy(&child_output.stderr),
    );

    // Step 2: in this completely separate OS process (empty TURN_WORKSPACE_SCOPES),
    // open a fresh AgentHandle on the same persisted store; natural boot recovery
    // (`initialize` -> `schedule_pending_router_followups`) must drain Turn 2.
    let recovered = AgentHandle::with_config(data_root, srv.config());
    recovered.set_autonomous_drain(true);
    while recovered.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let router_id = recovered
        .primary_router_id()
        .expect("primary Router binding must survive OS restart");

    wait_until(
        Duration::from_secs(15),
        || {
            recovered.pending_router_followups(&router_id).is_empty()
                && !recovered.session_status(&router_id).is_busy()
                && recovered.child_works(&router_id).len() == 1
                && worker_calls.load(Ordering::SeqCst) >= 1
        },
        "recovered Project B follow-up drains and spawns exactly one Worker",
    );

    wait_until(
        Duration::from_secs(10),
        || {
            let works = recovered.child_works(&router_id);
            works.len() == 1
                && !recovered.session_status(&works[0].work_id).is_busy()
                && !recovered.session_status(&router_id).is_busy()
        },
        "worker and router settle cleanly",
    );

    assert_eq!(
        router_dispatch_calls.load(Ordering::SeqCst),
        1,
        "recovered Project B follow-up must execute strictly once"
    );
    assert_eq!(
        worker_calls.load(Ordering::SeqCst),
        1,
        "spawned Project B Worker must execute strictly once"
    );
    let works = recovered.child_works(&router_id);
    assert_eq!(works.len(), 1);
    let work_id = &works[0].work_id;
    assert!(
        matches!(
            recovered.session_origin(work_id),
            Some(SessionOrigin::Project { .. })
        ),
        "recovered Worker must keep Project origin instead of falling back to Home: got {:?}",
        recovered.session_origin(work_id)
    );
    assert_eq!(
        recovered.session_bound_workspace(work_id).as_deref(),
        Some(canonical_proj_b.as_path()),
        "recovered Worker must execute strictly in Project B, never Home, Project A, or current window dir"
    );

    drop(recovered);
    drop(srv);
    drop(root);
}

#[test]
#[ignore = "child OS process entrypoint invoked by fix02_explicit_home_selection_survives_os_restart_and_project_a_switch"]
fn fix02_os_restart_child_home_helper() {
    let data_root =
        PathBuf::from(std::env::var(ENV_DATA_ROOT).expect("data root env"));
    let proj_a = PathBuf::from(std::env::var(ENV_PROJ_A).expect("proj a env"));
    let base_url = std::env::var(ENV_BASE_URL).expect("base url env");
    let hold_ready =
        PathBuf::from(std::env::var(ENV_HOLD_READY).expect("hold ready env"));

    let config = LlmConfig {
        base_url,
        api_key: Some("router-kernel-test-token".into()),
        provider: "openai".into(),
        model: "router-test-model".into(),
        ..LlmConfig::default()
    };
    let handle = AgentHandle::with_config(data_root, config);
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }

    let gen1 = handle.context_generation();
    let router_id = handle
        .submit_primary_router_chat_if_active(
            0x0211,
            "hold-turn-1-home-check",
            None,
            gen1,
            Some(AgentWorkspace::for_root(proj_a.clone())),
        )
        .expect("submit turn 1 in Project A");
    wait_until(
        Duration::from_secs(10),
        || flowy_core::fs::exists(&hold_ready).unwrap_or(false),
        "parent mock server observed Turn 1 holding Router busy",
    );

    // Explicitly choose Home (`expected_workspace = None`) while Router is busy.
    let gen2 = handle.context_generation();
    let queued_router = handle
        .submit_primary_router_chat_if_active(
            0x0212,
            "queued-turn-2-explicit-home",
            Some(&router_id),
            gen2,
            None,
        )
        .expect("enqueue explicit Home follow-up");
    assert_eq!(queued_router, router_id);

    // Switch window draft context to Project A before exiting process.
    handle
        .set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(proj_a)));
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: None,
    });
    std::process::exit(0);
}

#[test]
fn fix02_explicit_home_selection_survives_os_restart_and_project_a_switch() {
    let root = temp_dir("fix02-os-restart-home");
    let data_root = root.join("data");
    let proj_a = root.join("proj-a");
    let hold_ready = root.join("home-hold-ready.flag");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();

    let gate = PromptGate::new();
    let worker_calls = Arc::new(AtomicUsize::new(0));
    let worker_calls_c = Arc::clone(&worker_calls);
    let hold_ready_c = hold_ready.clone();
    let srv = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            let is_router = req.tool_names.iter().any(|t| t == "dispatch_work");
            if is_router {
                if req.last_tool_result.is_some() {
                    return MockReply::Text(
                        "Dispatched explicit Home work".into(),
                    );
                }
                if req.last_user.contains("hold-turn-1-home-check") {
                    let _ = std::fs::write(&hold_ready_c, b"held");
                    gate.enter_and_wait("hold-turn-1-home-check");
                    return MockReply::Text("turn 1 done".into());
                }
                if req.last_user.contains("queued-turn-2-explicit-home") {
                    return MockReply::ToolCalls(vec![(
                        "call-fix02-home".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Explicit Home Task",
                            "brief": "Run in explicit Home sandbox after restart",
                            "mode": "read_write",
                            "request_id": "req-fix02-home"
                        }),
                    )]);
                }
                return MockReply::Text("Router ack".into());
            }
            worker_calls_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("Home Worker done".into())
        }),
    );

    let current_exe = std::env::current_exe().expect("test binary path");
    let child_output = Command::new(&current_exe)
        .args([
            "--exact",
            "fix02_os_restart_child_home_helper",
            "--ignored",
            "--nocapture",
        ])
        .env(ENV_DATA_ROOT, &data_root)
        .env(ENV_PROJ_A, &proj_a)
        .env(ENV_BASE_URL, &srv.config().base_url)
        .env(ENV_HOLD_READY, &hold_ready)
        .output()
        .expect("spawn child OS process");
    gate.release_all();
    assert!(
        child_output.status.success(),
        "child failed: {}",
        String::from_utf8_lossy(&child_output.stderr)
    );

    let recovered = AgentHandle::with_config(data_root, srv.config());
    recovered.set_autonomous_drain(true);
    while recovered.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let router_id = recovered.primary_router_id().expect("primary router");
    wait_until(
        Duration::from_secs(15),
        || {
            recovered.pending_router_followups(&router_id).is_empty()
                && recovered.child_works(&router_id).len() == 1
                && worker_calls.load(Ordering::SeqCst) == 1
        },
        "explicit Home follow-up drains and executes strictly once",
    );
    let works = recovered.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(
        recovered.session_origin(&works[0].work_id),
        Some(SessionOrigin::Home),
        "explicit Home selection must stay Home after OS restart, never leaking into Project A"
    );
    assert_eq!(recovered.session_bound_workspace(&works[0].work_id), None);

    drop(recovered);
    drop(srv);
    drop(root);
}

#[test]
fn fix02_cancel_duplicate_and_retry_preserve_zero_or_single_execution_in_project_b()
 {
    let root = temp_dir("fix02-cancel-dup-retry");
    let data_root = root.join("data");
    let proj_a = root.join("proj-a");
    let proj_b = root.join("proj-b");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    let canonical_proj_b =
        flowy_agent::resolve_safe_local_dir(&proj_b).expect("safe proj B dir");

    let gate = PromptGate::new();
    let cancelled_hits = Arc::new(AtomicUsize::new(0));
    let dup_hits = Arc::new(AtomicUsize::new(0));
    let worker_hits = Arc::new(AtomicUsize::new(0));
    let transient_attempts = Arc::new(AtomicUsize::new(0));

    let cancelled_c = Arc::clone(&cancelled_hits);
    let dup_c = Arc::clone(&dup_hits);
    let worker_c = Arc::clone(&worker_hits);
    let transient_c = Arc::clone(&transient_attempts);
    let srv = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            let is_router = req.tool_names.iter().any(|t| t == "dispatch_work");
            if is_router {
                if req.last_tool_result.is_some() {
                    return MockReply::Text("Dispatched".into());
                }
                if req.last_user.contains("hold-turn-1") {
                    gate.enter_and_wait("hold-turn-1");
                    return MockReply::Text("turn 1 done".into());
                }
                if req.last_user.contains("must-be-cancelled") {
                    cancelled_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::Text("SHOULD NOT RUN".into());
                }
                if req.last_user.contains("dup-proj-b") {
                    dup_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "call-dup-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Project B Dedup Task",
                            "brief": "Run once in Project B from deduplicated followup",
                            "mode": "read_write",
                            "request_id": "req-dup-b"
                        }),
                    )]);
                }
                if req.last_user.contains("retry-proj-b-receipt") {
                    let attempt = transient_c.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        // First attempt fails transiently so AcceptanceQueue
                        // backoff retry path is exercised end-to-end.
                        return MockReply::HttpStatus(
                            503,
                            "transient upstream 503".into(),
                        );
                    }
                    return MockReply::ToolCalls(vec![(
                        "call-retry-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Project B Retried Task",
                            "brief": "Run in Project B after transient 503 retry",
                            "mode": "read_write",
                            "request_id": "req-retry-b"
                        }),
                    )]);
                }
                return MockReply::Text("ack".into());
            }
            worker_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("Worker B ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root, srv.config());
    handle.set_autonomous_drain(true);
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }

    // 1. Hold Router busy on Turn 1.
    let g1 = handle.context_generation();
    let router_id = handle
        .submit_primary_router_chat_if_active(
            0x0221,
            "hold-turn-1",
            None,
            g1,
            Some(AgentWorkspace::for_root(proj_a.clone())),
        )
        .expect("submit turn 1");
    gate.wait_for_key("hold-turn-1", Duration::from_secs(10));

    // 2. Enqueue a message to cancel AND a duplicate-delivered Project B message.
    let g2 = handle.context_generation();
    handle
        .submit_primary_router_chat_if_active(
            0x0222,
            "must-be-cancelled",
            Some(&router_id),
            g2,
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("enqueue cancellable followup");
    let cancel_sub_id = format!("submission-{:032x}", 0x0222_u128);
    let removed = handle
        .cancel_router_followup(&router_id, &cancel_sub_id)
        .expect("cancel followup");
    assert!(removed.is_some());

    // Submit the exact same submission ID twice while busy (duplicate delivery).
    handle
        .submit_primary_router_chat_if_active(
            0x0223,
            "dup-proj-b",
            Some(&router_id),
            g2,
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("enqueue dup #1");
    handle
        .submit_primary_router_chat_if_active(
            0x0223,
            "dup-proj-b",
            Some(&router_id),
            g2,
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("enqueue dup #2 idempotently");
    assert_eq!(
        handle.pending_router_followups(&router_id).len(),
        1,
        "cancelled item removed and duplicate submission deduplicated to 1"
    );

    // 3. Also test cancelling a deferred AcceptanceQueue receipt -> 0 execution.
    let cancel_rcpt = handle
        .accept_deferred_router_submission_with_scope(
            &router_id,
            PromptSubmission {
                text: "must-be-cancelled-receipt".into(),
                ..PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("accept cancellable receipt");
    handle
        .cancel_task(TaskTarget::Receipt(cancel_rcpt.id))
        .expect("cancel queued receipt");

    // Switch draft workspace to Project A and release Turn 1.
    handle.set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(
        proj_a.clone(),
    )));
    gate.release("hold-turn-1");

    wait_until(
        Duration::from_secs(15),
        || {
            handle.pending_router_followups(&router_id).is_empty()
                && handle.child_works(&router_id).len() == 1
                && worker_hits.load(Ordering::SeqCst) == 1
                && !handle.session_status(&router_id).is_busy()
        },
        "deduplicated Project B followup drains and spawns Worker in B",
    );

    // Duplicate retry of the already-committed submission ID must be a no-op.
    let _ = handle
        .submit_primary_router_chat_if_active(
            0x0223,
            "dup-proj-b",
            Some(&router_id),
            handle.context_generation(),
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("idempotent post-commit duplicate returns existing router");

    // 4. Exercise real AcceptanceQueue 503 transient failure -> automatic backoff
    //    retry -> preserves Project B scope even while window draft is Project A.
    let _retry_rcpt = handle
        .accept_deferred_router_submission_with_scope(
            &router_id,
            PromptSubmission {
                text: "retry-proj-b-receipt".into(),
                ..PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(proj_b)),
        )
        .expect("accept retryable Project B receipt");
    handle
        .set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(proj_a)));

    wait_until(
        Duration::from_secs(20),
        || {
            transient_attempts.load(Ordering::SeqCst) >= 2
                && handle.child_works(&router_id).len() == 2
                && worker_hits.load(Ordering::SeqCst) == 2
                && !handle.session_status(&router_id).is_busy()
        },
        "retried deferred Project B receipt succeeds on attempt 2 in Project B",
    );

    assert_eq!(
        cancelled_hits.load(Ordering::SeqCst),
        0,
        "cancelled follow-up and cancelled receipt must execute zero times"
    );
    assert_eq!(
        dup_hits.load(Ordering::SeqCst),
        1,
        "duplicate submission must execute strictly once"
    );
    assert_eq!(
        transient_attempts.load(Ordering::SeqCst),
        2,
        "transient 503 receipt must retry once and succeed on attempt 2"
    );
    assert_eq!(worker_hits.load(Ordering::SeqCst), 2);
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 2);
    for work in &works {
        assert_eq!(
            handle.session_bound_workspace(&work.work_id).as_deref(),
            Some(canonical_proj_b.as_path()),
            "every deduplicated and retried Worker must stay strictly in Project B"
        );
    }

    drop(handle);
    drop(srv);
    drop(root);
}

struct DirAccessRestoreGuard {
    path: PathBuf,
    denied: bool,
}

impl DirAccessRestoreGuard {
    fn revoke_read_access(path: &std::path::Path) -> Option<Self> {
        #[cfg(windows)]
        {
            let status = Command::new("icacls")
                .arg(path)
                .args(["/deny", "*S-1-1-0:(OI)(CI)(RX)"])
                .output()
                .ok()?
                .status;
            if status.success() && std::fs::read_dir(path).is_err() {
                return Some(Self {
                    path: path.to_path_buf(),
                    denied: true,
                });
            }
            None
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(path).ok()?.permissions();
            perms.set_mode(0o000);
            std::fs::set_permissions(path, perms).ok()?;
            if std::fs::read_dir(path).is_err() {
                return Some(Self {
                    path: path.to_path_buf(),
                    denied: true,
                });
            }
            None
        }
    }

    fn restore(&mut self) {
        if !self.denied {
            return;
        }
        self.denied = false;
        #[cfg(windows)]
        {
            let _ = Command::new("icacls")
                .arg(&self.path)
                .args(["/remove:d", "*S-1-1-0"])
                .output();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Ok(meta) = std::fs::metadata(&self.path) {
                let mut perms = meta.permissions();
                perms.set_mode(0o755);
                let _ = std::fs::set_permissions(&self.path, perms);
            }
        }
    }
}

impl Drop for DirAccessRestoreGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

#[test]
fn fix02_moved_revoked_and_legacy_missing_scope_keep_message_for_reconfirmation()
 {
    let root = temp_dir("fix02-unverified-scopes");
    let data_root = root.join("data");
    let proj_a = root.join("proj-a");
    let proj_b = root.join("proj-b");
    let proj_c = root.join("proj-c");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    std::fs::create_dir_all(&proj_c).unwrap();
    let canonical_proj_c =
        flowy_agent::resolve_safe_local_dir(&proj_c).expect("safe proj C dir");

    let gate = PromptGate::new();
    let unverified_hits = Arc::new(AtomicUsize::new(0));
    let worker_hits = Arc::new(AtomicUsize::new(0));
    let unverified_c = Arc::clone(&unverified_hits);
    let worker_c = Arc::clone(&worker_hits);
    let srv = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            let is_router = req.tool_names.iter().any(|t| t == "dispatch_work");
            if is_router {
                if req.last_tool_result.is_some() {
                    return MockReply::Text(
                        "Dispatched after reconfirm".into(),
                    );
                }
                if req.last_user.contains("hold-turn-for-move") {
                    gate.enter_and_wait("hold-turn-for-move");
                    return MockReply::Text("turn 1 done".into());
                }
                if req.last_user.contains("moved-proj-b")
                    || req.last_user.contains("revoked-proj-b")
                    || req.last_user.contains("legacy-missing-scope")
                {
                    unverified_c.fetch_add(1, Ordering::SeqCst);
                    return MockReply::ToolCalls(vec![(
                        "call-reconfirmed".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Reconfirmed Task",
                            "brief": "Run strictly in reconfirmed project",
                            "mode": "read_write",
                            "request_id": format!("req-{}", req.last_user)
                        }),
                    )]);
                }
                return MockReply::Text("ack".into());
            }
            worker_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("Worker done".into())
        }),
    );

    // --- Case 1: Workspace directory moved/deleted before dequeue ---
    let handle = AgentHandle::with_config(data_root.clone(), srv.config());
    handle.set_autonomous_drain(true);
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let router_id = handle
        .submit_primary_router_chat_if_active(
            0x0231,
            "hold-turn-for-move",
            None,
            handle.context_generation(),
            Some(AgentWorkspace::for_root(proj_a.clone())),
        )
        .expect("submit turn 1");
    gate.wait_for_key("hold-turn-for-move", Duration::from_secs(10));

    handle
        .submit_primary_router_chat_if_active(
            0x0232,
            "moved-proj-b",
            Some(&router_id),
            handle.context_generation(),
            Some(AgentWorkspace::for_root(proj_b.clone())),
        )
        .expect("enqueue in Project B before move");

    // Verify no reusable temporary permission fields are persisted in JSONL.
    let log_text = std::fs::read_to_string(
        data_root
            .join("sessions")
            .join(format!("{router_id}.jsonl")),
    )
    .expect("read router session log");
    assert!(log_text.contains("\"turn_scope\""));
    assert!(
        !log_text.contains("permission")
            && !log_text.contains("permit")
            && !log_text.contains("approved"),
        "persisted follow-up must record only minimal TurnScope, never reusable temporary permissions"
    );

    // Move Project B away and switch window draft to Project A before Turn 1 settles.
    let moved_proj_b = root.join("proj-b-moved-away");
    std::fs::rename(&proj_b, &moved_proj_b).expect("move proj B away");
    handle
        .set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(proj_a)));
    gate.release("hold-turn-for-move");
    wait_until(
        Duration::from_secs(10),
        || !handle.session_status(&router_id).is_busy(),
        "turn 1 settles",
    );
    std::thread::sleep(Duration::from_millis(250));

    let pending = handle.pending_router_followups(&router_id);
    assert_eq!(
        pending.len(),
        1,
        "moved workspace must preserve queued follow-up instead of dropping or executing"
    );
    assert_eq!(
        handle.router_followup_scope_status(&pending[0]),
        FollowupScopeStatus::NeedsReconfirmation {
            reason: FollowupScopeBlockReason::WorkspaceUnavailable,
        }
    );
    assert_eq!(
        unverified_hits.load(Ordering::SeqCst),
        0,
        "moved workspace must never silently fall back to Home, Project A, or current window dir"
    );
    assert_eq!(handle.child_works(&router_id).len(), 0);

    // --- Case 2: Permission revoked (unreadable dir) ---
    std::fs::rename(&moved_proj_b, &proj_b).expect("restore proj B path");
    if let Some(mut acl_guard) =
        DirAccessRestoreGuard::revoke_read_access(&proj_b)
    {
        assert_eq!(
            handle.router_followup_scope_status(&pending[0]),
            FollowupScopeStatus::NeedsReconfirmation {
                reason: FollowupScopeBlockReason::WorkspaceUnavailable,
            }
        );
        // Reconfirming against the still-unreadable dir must fail closed.
        assert_eq!(
            handle.reconfirm_router_followup_scope(
                &router_id,
                &pending[0].submission_id,
                Some(AgentWorkspace::for_root(proj_b.clone())),
            ),
            Err("project.folder_unavailable")
        );
        assert_eq!(unverified_hits.load(Ordering::SeqCst), 0);
        acl_guard.restore();
    }

    // Reconfirm explicitly into Project C -> runs strictly once in Project C!
    assert_eq!(
        handle.reconfirm_router_followup_scope(
            &router_id,
            &pending[0].submission_id,
            Some(AgentWorkspace::for_root(proj_c.clone())),
        ),
        Ok(true)
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.pending_router_followups(&router_id).is_empty()
                && handle.child_works(&router_id).len() == 1
                && worker_hits.load(Ordering::SeqCst) == 1
        },
        "reconfirmed follow-up executes in Project C",
    );
    let works_after_rc = handle.child_works(&router_id);
    assert_eq!(
        handle
            .session_bound_workspace(&works_after_rc[0].work_id)
            .as_deref(),
        Some(canonical_proj_c.as_path())
    );
    drop(handle);

    // --- Case 3: Legacy queued record on disk omitting `turn_scope` ---
    // Append a genuine legacy MetadataPatch JSONL line with a queued followup
    // lacking the `turn_scope` field, then open a fresh handle.
    let log_path = data_root
        .join("sessions")
        .join(format!("{router_id}.jsonl"));
    let legacy_sub = format!("submission-{:032x}", 0x0239_u128);
    let existing = std::fs::read_to_string(&log_path).expect("read log");
    let mut last_record: serde_json::Value = existing
        .lines()
        .rev()
        .find_map(|line| {
            let v: serde_json::Value = serde_json::from_str(line).ok()?;
            v.get("record").cloned()
        })
        .expect("latest record snapshot");
    last_record["pending_router_followups"] = json!([{
        "submission_id": legacy_sub,
        "text": "legacy-missing-scope",
        "created_at_ms": 999
    }]);
    let patch_line = serde_json::to_string(&json!({
        "op": "metadata_patch",
        "record": last_record
    }))
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&log_path)
        .and_then(|mut f| {
            std::io::Write::write_all(
                &mut f,
                format!("{patch_line}\n").as_bytes(),
            )
        })
        .expect("append legacy followup patch");

    let hits_before_legacy_boot = unverified_hits.load(Ordering::SeqCst);
    let reopened = AgentHandle::with_config(data_root, srv.config());
    reopened.set_autonomous_drain(true);
    while reopened.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(300));

    let legacy_pending = reopened.pending_router_followups(&router_id);
    assert_eq!(
        legacy_pending.len(),
        1,
        "legacy queued record without turn_scope must remain readable and preserved"
    );
    assert!(legacy_pending[0].turn_scope.is_none());
    assert_eq!(
        reopened.router_followup_scope_status(&legacy_pending[0]),
        FollowupScopeStatus::NeedsReconfirmation {
            reason: FollowupScopeBlockReason::MissingScope,
        }
    );
    assert_eq!(
        unverified_hits.load(Ordering::SeqCst),
        hits_before_legacy_boot,
        "legacy queued record missing scope must never silently run in Home, A, or current window dir"
    );

    // Explicit reconfirm executes it once in Project C.
    assert_eq!(
        reopened.reconfirm_router_followup_scope(
            &router_id,
            &legacy_sub,
            Some(AgentWorkspace::for_root(proj_c)),
        ),
        Ok(true)
    );
    wait_until(
        Duration::from_secs(15),
        || {
            !reopened.has_busy_session()
                && reopened.pending_router_followups(&router_id).is_empty()
                && reopened.child_works(&router_id).len() == 2
                && worker_hits.load(Ordering::SeqCst) == 2
        },
        "reconfirmed legacy record executes strictly once in Project C",
    );
    assert_eq!(
        unverified_hits.load(Ordering::SeqCst),
        hits_before_legacy_boot + 1
    );
    let all_works = reopened.child_works(&router_id);
    assert_eq!(all_works.len(), 2);
    for work in &all_works {
        assert_eq!(
            reopened.session_bound_workspace(&work.work_id).as_deref(),
            Some(canonical_proj_c.as_path())
        );
    }

    drop(reopened);
    drop(srv);
    drop(root);
}

#[test]
fn fix02_existing_router_catalog_loading_drain_executes_worker_in_project_b() {
    let root = temp_dir("fix02-catalog-loading-drain");
    let data_root = root.join("data");
    let proj_a = root.join("proj-a");
    let proj_b = root.join("proj-b");
    std::fs::create_dir_all(&data_root).unwrap();
    std::fs::create_dir_all(&proj_a).unwrap();
    std::fs::create_dir_all(&proj_b).unwrap();
    let canonical_proj_b =
        flowy_agent::resolve_safe_local_dir(&proj_b).expect("safe proj B dir");

    let worker_hits = Arc::new(AtomicUsize::new(0));
    let worker_c = Arc::clone(&worker_hits);
    let srv = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            let is_router = req.tool_names.iter().any(|t| t == "dispatch_work");
            if is_router {
                if req.last_tool_result.is_some() {
                    return MockReply::Text("Dispatched catalog-load B".into());
                }
                if req.last_user.contains("catalog-load-proj-b") {
                    return MockReply::ToolCalls(vec![(
                        "call-cat-b".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "Catalog Load Project B",
                            "brief": "Execute deferred catalog-loading request in B",
                            "mode": "read_write",
                            "request_id": "req-cat-b"
                        }),
                    )]);
                }
                return MockReply::Text("ack".into());
            }
            worker_c.fetch_add(1, Ordering::SeqCst);
            MockReply::Text("Worker B done".into())
        }),
    );

    // Existing primary Router + accept_deferred_router_submission_with_scope(Project B)
    // while catalog loading -> switch new-session draft to A -> enable config & drain!
    let handle = AgentHandle::with_config(data_root, srv.config());
    while handle.is_initializing() {
        std::thread::sleep(Duration::from_millis(5));
    }
    let router_id = handle
        .ensure_primary_router_session()
        .expect("bind primary router");
    assert_eq!(handle.session_role(&router_id), SessionRole::Router);
    assert_eq!(handle.session_bound_workspace(&router_id), None);

    let receipt = handle
        .accept_deferred_router_submission_with_scope(
            &router_id,
            PromptSubmission {
                text: "catalog-load-proj-b".into(),
                ..PromptSubmission::default()
            },
            SessionOrigin::Project { project_id: None },
            Some(AgentWorkspace::for_root(proj_b)),
        )
        .expect("accept deferred with Project B scope");
    assert_eq!(
        receipt.target_session_id.as_deref(),
        Some(router_id.as_str())
    );
    handle
        .set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(proj_a)));

    handle.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(15),
        || {
            handle.pending_acceptances().is_empty()
                && handle.child_works(&router_id).len() == 1
                && worker_hits.load(Ordering::SeqCst) == 1
        },
        "deferred existing-router Project B receipt drains into Project B Worker",
    );

    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    assert_eq!(
        handle.session_bound_workspace(&works[0].work_id).as_deref(),
        Some(canonical_proj_b.as_path()),
        "existing Router catalog_loading drain must route Worker strictly to Project B"
    );
    assert_eq!(
        handle.session_bound_workspace(&router_id),
        None,
        "primary Router itself must remain Home-scoped"
    );
    assert_eq!(
        handle.router_followup_scope_status(
            &flowy_agent::PendingRouterFollowup {
                submission_id: "sub-check".into(),
                text: "ok".into(),
                reply_to_object_id: None,
                created_at_ms: 0,
                submission: None,
                turn_scope: Some(TurnScope::home()),
            }
        ),
        FollowupScopeStatus::Verified
    );

    drop(handle);
    drop(srv);
    drop(root);
}
