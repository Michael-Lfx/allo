use super::{
    AcceptanceQueue, AgentHandle, CancelToken, ContentBlock, LlmConfig,
    Message, MessageSource, ReceiptState, Role, SessionOrigin, SessionRecord,
    TurnState, confined_to, lock, model_route, next_stamp,
};
use crate::projection::{ChatLine, VerificationIssue};
use flowy_agent_core::types::ToolCallArgs;
use std::path::Path;
use std::sync::Arc;

#[test]
fn crash_after_engine_commit_reconciles_receipt_without_rerunning_while_user_only_stays_retryable()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-crash-reconcile-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let receipt = handle
        .accept_deferred("complete once then crash before journal")
        .expect("accept");
    let run = handle.run_accepted_once().expect("claim").expect("claimed");
    super::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || !handle.has_busy_session(),
        "claimed receipt settles before crash simulation",
    );
    assert!(!handle.has_busy_session());
    // Simulate process crash AFTER engine committed history, BEFORE
    // `finish_accepted(true)` wrote `Completed` to acceptance/journal.jsonl.
    drop(handle);

    // Also simulate a second receipt whose engine session crashed right
    // after `Engine::prepare` wrote only the User message (status=Running).
    let queue = AcceptanceQueue::new(root.clone());
    let user_only = queue
        .accept(None, "crashed after prepare", 1_000)
        .expect("accept second");
    let _ = queue
        .take(&user_only.id, "attempt-prep-only", 1_100, 1)
        .expect("take second");
    let _ = queue
        .bind(
            &user_only.id,
            "attempt-prep-only",
            "s-prep-only",
            "submission-prep-only",
            1_110,
        )
        .expect("bind second");
    let mut index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    index.upsert(SessionRecord {
        id: "s-prep-only".into(),
        status: TurnState::Running,
        messages: vec![Message {
            id: "submission-prep-only".into(),
            role: Role::User,
            content: vec![ContentBlock::text("crashed after prepare")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        origin: SessionOrigin::Home,
        ..SessionRecord::default()
    });
    index.save(&root).expect("save history");

    // Reopen a fresh handle: `boot()` must reconcile receipt 1 to Completed
    // without re-running it, and must NOT mark user-only receipt 2 done.
    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        reopened.receipt_state(&receipt.id),
        Some(ReceiptState::Completed),
        "committed engine turn must reconcile to Completed on restart"
    );
    assert_eq!(
        reopened.receipt_state(&user_only.id),
        Some(ReceiptState::Retrying),
        "user-only pre-run prompt must never be mistaken for a committed turn"
    );
    let pending_ids: Vec<String> = reopened
        .pending_acceptances()
        .into_iter()
        .map(|item| item.id)
        .collect();
    assert_eq!(pending_ids, vec![user_only.id]);

    // Verify original session history was not duplicated by a rerun.
    let restored_history =
        flowy_agent_core::SessionIndex::load(&root).expect("reload");
    let committed_session = restored_history
        .get(&run.session_id)
        .expect("original session");
    let user_msgs = committed_session
        .messages
        .iter()
        .filter(|msg| msg.role == Role::User)
        .count();
    assert_eq!(user_msgs, 1, "committed receipt must execute exactly once");

    drop(reopened);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn override_deliver_artifact_rejects_swapped_file_after_failed_report() {
    let root = std::env::temp_dir()
        .join(format!("flowy-override-tamper-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let session_id = handle.create_home_session().expect("home session");
    let workspace_root = lock(&handle.inner.engine)
        .as_ref()
        .and_then(|engine| engine.session(&session_id))
        .and_then(|record| record.workspace.map(|ws| ws.root))
        .expect("home workspace");
    let deck = workspace_root
        .join("outputs")
        .join("sub-1")
        .join("deck.pptx");
    std::fs::create_dir_all(deck.parent().unwrap()).unwrap();
    std::fs::write(&deck, b"PK\x03\x04original-failed-deck").unwrap();

    let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let report = gate
        .record_report(
            &deck,
            vec![crate::delivery::Issue {
                code: "STRUCTURE".to_owned(),
                field: "brief_min_slides".to_owned(),
            }],
            1_000,
        )
        .expect("record failed report");

    // Swap the bytes on disk after the failed verification card opened.
    std::fs::write(&deck, b"PK\x03\x04tampered-after-card-opened").unwrap();

    let err = handle
        .override_deliver_artifact(
            &session_id,
            &report.id,
            &deck.display().to_string(),
        )
        .expect_err(
            "override must reject bytes changed after the failed report",
        );
    assert_eq!(err, "chat.publish.not_verified");
    let artifacts = handle
        .artifact_store()
        .expect("store")
        .list()
        .expect("list");
    assert_eq!(artifacts.len(), 0);
    let events =
        std::fs::read_to_string(root.join("delivery").join("events.jsonl"))
            .unwrap_or_default();
    assert!(!events.contains("deliver_override"));
    assert!(!events.contains("\"deliver\""));

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn disabled_semantic_verify_makes_zero_cloud_requests() {
    let listener =
        std::net::TcpListener::bind("127.0.0.1:0").expect("bind probe");
    let addr = listener.local_addr().expect("addr");
    listener.set_nonblocking(true).expect("nonblocking");

    let root = std::env::temp_dir()
        .join(format!("flowy-l3-disclosure-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: Some("test-key".to_owned()),
            base_url: format!("http://{addr}/v1"),
            model: "test-model".to_owned(),
            provider: "openai".to_owned(),
            ..LlmConfig::default()
        },
    );
    handle.set_semantic_verify_enabled(false);
    assert!(!handle.semantic_verify_enabled());

    let deck = root.join("deck.pptx");
    crate::pptx::write_deck(&deck, "T", &["one".to_owned()]).unwrap();
    let store = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let semantic = handle.semantic_verify_enabled().then(|| {
        crate::semantic_verify::SemanticContext {
            brief: "T".to_owned(),
            route: model_route(&lock(&handle.inner.config)),
            api_key: "test-key".to_owned(),
            turn_index: 0,
            telemetry_sink: None,
        }
    });
    let tool = crate::verify::definition_with_semantic_and_contract(
        Some(store),
        semantic,
        None,
    );
    let context = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some("s-l3".to_owned()),
        cwd: Some(root.display().to_string()),
        todos: None,
        submission_id: Some("sub-l3".to_owned()),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: true,
    };
    let args = ToolCallArgs {
        call_id: "call-l3-off".to_owned(),
        name: "verify_deck".to_owned(),
        arguments: serde_json::json!({
            "path": "deck.pptx",
            "slides": 1,
            "anchors": [
                {"anchor": "S0-title", "value": "T"},
                {"anchor": "S0-body", "value": "one"},
            ],
        }),
    };
    let rt = tokio::runtime::Runtime::new().expect("rt");
    let result = rt.block_on((tool.execute)(args, context));
    assert!(matches!(
        result,
        flowy_agent_core::ToolExecutionResult::Success { .. }
    ));
    assert!(
        matches!(
            listener.accept(),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock
        ),
        "disabling host semantic verification must make zero outbound requests"
    );

    drop(rt);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn confined_to_blocks_nonexistent_child_under_escaping_link() {
    let root = std::env::temp_dir()
        .join(format!("flowy-confined-escape-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    let link = workspace.join("escape_link");
    #[cfg(windows)]
    let linked = std::process::Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            &link.display().to_string(),
            &outside.display().to_string(),
        ])
        .status()
        .is_ok_and(|status| status.success());
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, &link).is_ok();

    assert!(linked, "test fixture must create directory link");
    // Multi-level non-existent path inside the link must be rejected!
    assert!(
        !confined_to(&workspace, "escape_link/new_sub/evil.txt"),
        "escaping link with non-existent descendant must not pass confined_to"
    );
    // Symlink + `..` traversal must resolve link before folding `..` so
    // `escape_link/../anything` never collapses back inside `workspace`.
    assert!(
        !confined_to(&workspace, "escape_link/../escaped_sibling.txt"),
        "symlink followed by parent traversal must not collapse inside workspace"
    );
    // Windows reserved device names must always be refused.
    assert!(!confined_to(&workspace, "CON"));
    assert!(!confined_to(&workspace, "subdir/NUL.txt"));
    assert!(!confined_to(&workspace, "COM1"));
    // Normal non-existent multi-level path inside workspace must still pass.
    assert!(confined_to(&workspace, "outputs/new_sub/good.txt"));

    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn shell_policy_guard_blocks_dangerous_commands_and_allows_workspace_work() {
    let cwd = Path::new("workspace");
    for blocked in [
        ("bash", "tccutil reset All com.flowy.app"),
        ("bash", "rm -rf /"),
        ("powershell", "Remove-Item -Recurse -Force C:\\Windows"),
        (
            "powershell",
            "Get-Content $env:APPDATA\\Flowy\\Flowy\\data\\auth\\session.json",
        ),
    ] {
        let args = ToolCallArgs {
            call_id: "c-block".to_owned(),
            name: blocked.0.to_owned(),
            arguments: serde_json::json!({ "command": blocked.1 }),
        };
        assert!(
            super::shell_policy_guard(cwd, &args).is_some(),
            "expected shell_policy_guard to block {blocked:?}"
        );
    }
    for allowed in [
        ("powershell", "Write-Output 'ok'"),
        ("bash", "rm -rf ./tmp_out"),
    ] {
        let args = ToolCallArgs {
            call_id: "c-allow".to_owned(),
            name: allowed.0.to_owned(),
            arguments: serde_json::json!({ "command": allowed.1 }),
        };
        assert_eq!(
            super::shell_policy_guard(cwd, &args),
            None,
            "expected shell_policy_guard to allow {allowed:?}"
        );
    }
}

#[test]
fn dropping_handle_while_autonomous_drain_runs_never_panics_runtime() {
    let root = std::env::temp_dir()
        .join(format!("flowy-rt-drop-safety-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    handle.set_autonomous_drain(true);
    handle
        .accept_deferred("queued right before immediate handle drop")
        .expect("accept");
    // Drop immediately while autonomous drain worker task may still hold a
    // strong `Arc<AgentRuntime>` upgrade inside Tokio worker threads.
    drop(handle);
    std::thread::sleep(std::time::Duration::from_millis(50));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn session_needs_attention_clears_after_turn_2_succeeds_and_flags_partial() {
    let root = std::env::temp_dir()
        .join(format!("flowy-attention-turns-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let session = handle.create_home_session().expect("session");
    {
        let lines = vec![
            ChatLine::User {
                text: "Turn 1".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Verification {
                report_id: "r1".into(),
                artifact_path: "outputs/sub-1/deck.pptx".into(),
                artifact_hash: "aaaa".into(),
                ok: false,
                issues: vec![VerificationIssue {
                    code: "STRUCTURE".into(),
                    field: "slides".into(),
                }],
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        ];
        lock(&handle.inner.state.live)
            .get_mut(&session)
            .expect("live session")
            .projection
            .lines = lines;
    }
    assert!(handle.session_needs_attention(&session));

    // Turn 2 succeeds cleanly -> latest turn has no failed card.
    {
        let turn2 = [
            ChatLine::User {
                text: "Turn 2 fix".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Verification {
                report_id: "r2".into(),
                artifact_path: "outputs/sub-2/deck.pptx".into(),
                artifact_hash: "bbbb".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: None,
            },
        ];
        lock(&handle.inner.state.live)
            .get_mut(&session)
            .expect("live session")
            .projection
            .lines
            .extend(turn2);
    }
    assert!(
        !handle.session_needs_attention(&session),
        "Turn 1 failure must not keep attention badge stuck after Turn 2 passes"
    );

    // Latest submission Partial without failed card still needs attention.
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    engine
        .set_submission_outcome(
            &session,
            "submission-partial-1",
            flowy_agent_core::SubmissionOutcome::Partial {
                missing: vec!["budget.xlsx".into()],
            },
        )
        .expect("set outcome");
    assert!(handle.session_needs_attention(&session));

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn boot_emits_receipt_updates_after_initialized_and_releases_stale_lease() {
    let root =
        std::env::temp_dir().join(format!("flowy-boot-order-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let queue = AcceptanceQueue::new(root.clone());
    let now = super::now_ms();
    let stale = queue.accept(None, "crashed in flight", now).unwrap();
    queue
        .take(&stale.id, "dead-proc-att", now, 60_000)
        .unwrap()
        .unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let updates = handle.drain_updates();
    let init_pos = updates
        .iter()
        .position(|u| matches!(u, super::AgentUpdate::Initialized))
        .expect("Initialized emitted");
    let receipt_pos = updates
        .iter()
        .position(|u| {
            matches!(
                u,
                super::AgentUpdate::Receipt {
                    id,
                    state: ReceiptState::Retrying
                } if id == &stale.id
            )
        })
        .expect("stale lease released to Retrying on boot");
    assert!(
        receipt_pos > init_pos,
        "boot receipt updates must arrive strictly after AgentUpdate::Initialized"
    );
    assert_eq!(
        handle.receipt_state(&stale.id),
        Some(ReceiptState::Retrying)
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn disambiguation_card_survives_restart_and_resolves_only_selected_object() {
    let root = std::env::temp_dir()
        .join(format!("flowy-s1-disambig-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let wait_idle = |handle: &AgentHandle, sid: &str| {
        super::router_tests::common::wait_until(
            std::time::Duration::from_secs(5),
            || !handle.session_status(sid).is_busy(),
            &format!("session {sid} remained busy"),
        );
    };

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    // Turn 1: BASE contract (xlsx + pptx, 30万, 2026-11-27)
    handle
        .submit_chat(
            101,
            "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期是 2026 年 11 月 27 日",
        )
        .unwrap();
    wait_idle(&handle, &sid);
    // Turn 2: Pending proposal recorded as Record (must not mutate 30万)
    handle
        .submit_chat(
            102,
            "会议记录：客户口头提到报价可考虑 35 万元，尚待确认，先别改正式文件。",
        )
        .unwrap();
    wait_idle(&handle, &sid);
    // Turn 3: Twin PPT added
    handle
        .submit_chat(
            103,
            "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
        )
        .unwrap();
    wait_idle(&handle, &sid);
    // Turn 4: Ambiguous edit -> must park in WaitingForUser WITHOUT running a worker
    handle
        .submit_chat(104, "把刚才那份的报价改成 32 万元。")
        .unwrap();
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    // Retrying the exact same submission id is idempotent (no duplicate card or user bubble).
    let lines_before_retry = handle.session_lines(&sid).len();
    assert_eq!(
        handle
            .submit_chat(104, "把刚才那份的报价改成 32 万元。")
            .unwrap(),
        sid
    );
    assert_eq!(handle.session_pending_cards(&sid).len(), 1);
    assert_eq!(handle.session_lines(&sid).len(), lines_before_retry);
    // Sending a brand-new fresh message while a PendingCard exists must be refused.
    assert_eq!(
        handle.submit_chat(105, "再补充一个新需求"),
        Err("notice.card_pending")
    );
    assert!(!handle.has_busy_session());
    assert!(handle.session_needs_attention(&sid));
    let cards = handle.session_pending_cards(&sid);
    assert_eq!(cards.len(), 1);
    let (card_id, ppt1_id, ppt2_id, xlsx_id) = match &cards[0] {
        super::PendingCard::Disambiguation {
            card_id,
            options,
            impact_boundary,
            ..
        } => {
            assert_eq!(options.len(), 3, "2 PPTs + 1 XLSX, Record excluded");
            assert!(impact_boundary.contains("只改所选"));
            let p1 = options
                .iter()
                .find(|o| o.label == "青禾项目报价汇报.pptx")
                .unwrap()
                .object_id
                .clone();
            let p2 = options
                .iter()
                .find(|o| o.label == "青禾项目内部讨论稿.pptx")
                .unwrap()
                .object_id
                .clone();
            let x = options
                .iter()
                .find(|o| o.extension == "xlsx")
                .unwrap()
                .object_id
                .clone();
            (card_id.clone(), p1, p2, x)
        }
        other @ (super::PendingCard::ToolApproval { .. }
        | super::PendingCard::ScopeConfirm { .. }) => {
            panic!("expected Disambiguation card, got {other:?}")
        }
    };

    // Bind a queued receipt to this WaitingForUser session to prove boot
    // protects its lease from being forcibly released/requeued.
    let queue = AcceptanceQueue::new(root.clone());
    let now = super::now_ms();
    let pinned_receipt = queue
        .accept(Some(&sid), "deferred while waiting", now)
        .unwrap();
    queue
        .take(&pinned_receipt.id, "wait-att", now, 120_000)
        .unwrap()
        .unwrap();
    queue
        .bind(&pinned_receipt.id, "wait-att", &sid, "sub-wait", now)
        .unwrap();

    // Graceful shutdown must NOT cancel a WaitingForUser session.
    handle.prepare_shutdown_with_timeout(std::time::Duration::from_millis(200));
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    drop(handle);

    // Cold restart must restore WaitingForUser + PendingCard + protect lease.
    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        reopened.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    assert_eq!(reopened.session_pending_cards(&sid).len(), 1);
    assert_eq!(
        reopened.receipt_state(&pinned_receipt.id),
        Some(ReceiptState::Running),
        "WaitingForUser session's lease must not be forcibly released at boot"
    );

    // Invalid object_id is rejected fail-closed.
    assert_eq!(
        reopened.apply_card_action(super::CardAction::ResolveCard {
            session_id: sid.clone(),
            card_id: card_id.clone(),
            selection: super::CardSelection::Disambiguate {
                object_ids: vec!["record-nonexistent".to_owned()],
            },
        }),
        Err("notice.card_selection_invalid")
    );

    // Resolve card selecting ONLY PPT #1 -> resumes and isolates sibling objects.
    let outcome = reopened
        .apply_card_action(super::CardAction::ResolveCard {
            session_id: sid.clone(),
            card_id: card_id.clone(),
            selection: super::CardSelection::Disambiguate {
                object_ids: vec![ppt1_id.clone()],
            },
        })
        .expect("resolve disambiguation card");
    assert_eq!(
        outcome,
        super::CardActionOutcome::CardResolved {
            card_id,
            resumed: true,
        }
    );
    wait_idle(&reopened, &sid);
    assert_eq!(reopened.session_pending_cards(&sid), Vec::new());

    let engine = lock(&reopened.inner.engine).clone().expect("engine");
    let rec = engine.session(&sid).expect("session record");
    let wc = rec.work_contract.expect("work contract");
    assert_eq!(
        wc.confirmed_facts_for(&ppt1_id)
            .get("quote")
            .map(String::as_str),
        Some("32万")
    );
    assert_eq!(
        wc.confirmed_facts_for(&ppt2_id)
            .get("quote")
            .map(String::as_str),
        Some("30万")
    );
    assert_eq!(
        wc.confirmed_facts_for(&xlsx_id)
            .get("quote")
            .map(String::as_str),
        Some("30万")
    );
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn canonical_tool_args_hash_is_order_independent_sha256() {
    let a = serde_json::json!({
        "b": 2,
        "a": { "z": true, "y": "hello" },
        "command": "rm -rf ./outputs"
    });
    let b = serde_json::json!({
        "command": "rm -rf ./outputs",
        "a": { "y": "hello", "z": true },
        "b": 2
    });
    let c = serde_json::json!({
        "command": "rm -rf ./other",
        "a": { "y": "hello", "z": true },
        "b": 2
    });
    let hash_a = super::canonical_tool_args_hash("bash", &a);
    let hash_b = super::canonical_tool_args_hash("bash", &b);
    let hash_c = super::canonical_tool_args_hash("bash", &c);
    assert_eq!(hash_a.len(), 64, "must be full SHA-256 hex digest");
    assert_eq!(hash_a, hash_b);
    assert_ne!(hash_a, hash_c);
    assert_ne!(hash_a, super::canonical_tool_args_hash("powershell", &a));
}

#[test]
fn branch_heartbeat_updates_strictly_on_real_events_and_never_fabricates_progress()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-s3-heartbeat-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    assert_eq!(handle.session_heartbeat(&sid), None);

    use flowy_agent_core::TurnObserver as _;
    let observer = super::UiObserver {
        state: Arc::clone(&handle.inner.state),
    };
    observer.tool_start(
        &sid,
        "c1",
        "read_file",
        &serde_json::json!({"path": "brief.md"}),
    );
    let snap1 = handle
        .session_heartbeat(&sid)
        .expect("heartbeat after tool_start");
    assert_eq!(snap1.last_completed, None);
    assert!(snap1.awaiting_evidence);
    assert!(snap1.current_action.contains("read_file"));
    // Repeated reads with zero new events must return the exact same snapshot.
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_eq!(handle.session_heartbeat(&sid), Some(snap1));

    observer.tool_end(&sid, "c1", "read_file", "ok", false);
    let snap2 = handle
        .session_heartbeat(&sid)
        .expect("heartbeat after tool_end");
    assert_eq!(snap2.last_completed.as_deref(), Some("read_file"));
    assert!(snap2.last_completed_at_ms.is_some());
    assert!(!snap2.awaiting_evidence);

    observer.finished(&sid, flowy_agent_core::LoopOutcome::Completed);
    let snap3 = handle
        .session_heartbeat(&sid)
        .expect("heartbeat preserved after finish");
    assert_eq!(snap3.last_completed.as_deref(), Some("read_file"));
    assert_eq!(snap3.current_action, "");
    assert_eq!(snap3.next_check_hint, None);
    assert!(!snap3.awaiting_evidence);

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn resolve_card_action_rolls_back_card_status_and_grants_when_resume_fails() {
    let root = std::env::temp_dir()
        .join(format!("flowy-card-rollback-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    // Approval replays the blocked call from this turn, never the preview.
    let command = "echo rollback";
    let args = serde_json::json!({ "command": command });
    let args_hash = super::canonical_tool_args_hash("bash", &args);
    for (id, role, source, block) in [
        (
            "submission-1",
            Role::User,
            MessageSource::User,
            ContentBlock::text("Run a command"),
        ),
        (
            "assistant-1",
            Role::Assistant,
            MessageSource::Model {
                provider: "test".into(),
                model: "test".into(),
            },
            ContentBlock::ToolCall {
                id: "call-1".into(),
                name: "bash".into(),
                arguments: args.to_string(),
            },
        ),
        (
            "result-1",
            Role::User,
            MessageSource::Tool {
                tool: "bash".into(),
            },
            ContentBlock::ToolResult {
                tool_call_id: "call-1".into(),
                content: vec![ContentBlock::text(
                    "TOOL_APPROVAL_REQUIRED: awaiting explicit user confirmation",
                )],
                is_error: Some(true),
                artifact: None,
            },
        ),
    ] {
        engine
            .append_message(
                &sid,
                Message {
                    id: id.into(),
                    role,
                    source,
                    content: vec![block],
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                },
            )
            .unwrap();
    }
    let card = super::PendingCard::ToolApproval {
        card_id: "approval-rollback-1".into(),
        created_at_ms: 100,
        tool_name: "bash".into(),
        target_summary: "bash".into(),
        args_hash: args_hash.clone(),
        risk_reason: "destructive".into(),
        command_preview: command.into(),
    };
    engine.park_pending_card(&sid, card, None).unwrap();
    lock(&handle.inner.state.live).get_mut(&sid).unwrap().status =
        super::TurnStatus::WaitingForUser;

    // Force `submit_message_targeted_locked` to fail with storage error.
    *lock(&handle.inner.state.load_failed) = true;

    assert_eq!(
        handle.apply_card_action(super::CardAction::ResolveCard {
            session_id: sid.clone(),
            card_id: "approval-rollback-1".into(),
            selection: super::CardSelection::ApproveTool { args_hash },
        }),
        Err("notice.session_storage_failed")
    );
    assert_eq!(handle.session_pending_cards(&sid).len(), 1);
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    assert!(
        !handle.inner.state.approvals.has_grants(&sid),
        "failed ApproveTool resume must roll back approved_tool_calls grant"
    );

    assert_eq!(
        handle.apply_card_action(super::CardAction::ResolveCard {
            session_id: sid.clone(),
            card_id: "approval-rollback-1".into(),
            selection: super::CardSelection::DenyTool {
                reason: Some("nope".into()),
            },
        }),
        Err("notice.session_storage_failed")
    );
    assert_eq!(handle.session_pending_cards(&sid).len(), 1);
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    assert!(
        handle
            .inner
            .state
            .approvals
            .denied_turn_reason(&sid)
            .is_none(),
        "failed DenyTool resume must roll back denied_tool_turns"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn unconsumed_tool_approval_expires_and_user_denied_blocks_all_non_readonly_tools()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-approval-expiry-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    let state = Arc::clone(&handle.inner.state);

    // 1) Unconsumed approved_tool_calls must clear on finished, stop_settled, and waiting_for_user.
    use flowy_agent_core::TurnObserver as _;
    let observer = super::UiObserver {
        state: Arc::clone(&state),
    };
    for event in 0..3 {
        state.approvals.grant_tool_call(
            &sid,
            super::ApprovedToolGrant::host("bash".into(), "f".repeat(64)),
        );
        match event {
            0 => observer
                .finished(&sid, flowy_agent_core::LoopOutcome::Completed),
            1 => observer.stop_settled(
                &sid,
                &flowy_agent_core::StopHandoffManifest::default(),
            ),
            _ => observer.waiting_for_user(
                &sid,
                &super::PendingCard::ToolApproval {
                    card_id: "c-exp".into(),
                    created_at_ms: 1,
                    tool_name: "bash".into(),
                    target_summary: "bash".into(),
                    args_hash: "e".repeat(64),
                    risk_reason: "risk".into(),
                    command_preview: "rm -rf ./out".into(),
                },
            ),
        }
        let waiting = handle
            .drain_updates()
            .into_iter()
            .filter_map(|u| match u {
                super::AgentUpdate::PendingCardRaised {
                    session_id,
                    card_id,
                } => Some((session_id, card_id)),
                _ => None,
            })
            .collect::<Vec<_>>();
        if event == 2 {
            assert_eq!(waiting, vec![(sid.clone(), "c-exp".to_owned())]);
        } else {
            assert_eq!(waiting, Vec::new());
        }
        assert!(
            !state.approvals.has_grants(&sid),
            "approved_tool_calls must expire at turn boundary #{event}"
        );
    }

    // 2) Turn-scoped UserDenied uses a read-only allowlist so publish_file
    //    and any future mutating tool are blocked while read_file/verify_deck stay allowed.
    state
        .approvals
        .record_denied_turn(&sid, "user rejected delete".into());
    let hook = super::build_pre_tool_hook(super::PreToolHookSpec {
        claim: None,
        submission_id: None,
        expected_task_version: None,
        dependency_context: None,
        staging_output: None,
        session_id: sid,
        cwd: root.clone(),
        origin: flowy_agent_core::SessionOrigin::Home,
        active_skill_ids: Vec::new(),
        state: Arc::clone(&state),
        registry: super::ToolRegistry::new(),
        providers: Vec::new(),
        mounted_provenance: std::collections::HashMap::new(),
        process_nonce: "test-nonce".into(),
        force_reconfirm_tools: std::collections::BTreeSet::new(),
        allowed_write_targets: None,
        has_scoped_target_lock: false,
    });
    for blocked_tool in [
        "publish_file",
        "write_file",
        "edit_file",
        "bash",
        "powershell",
        "create_deck",
        "create_docx",
        "create_xlsx",
        "future_mutating_tool",
    ] {
        assert!(
            matches!(
                hook("test-call", blocked_tool, &serde_json::json!({})),
                flowy_agent_core::PreToolDecision::Deny { ref reason }
                    if reason.contains("USER_DENIED")
            ),
            "UserDenied must block non-readonly tool {blocked_tool}"
        );
    }
    for allowed_tool in [
        "read_file",
        "glob",
        "grep",
        "ls",
        "list_dir",
        "find_files",
        "verify_deck",
        "verify_artifact",
    ] {
        assert_eq!(
            hook("test-call", allowed_tool, &serde_json::json!({})),
            flowy_agent_core::PreToolDecision::Allow,
            "UserDenied must keep read-only tool {allowed_tool} allowed"
        );
    }

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn revise_active_contract_reports_waiting_for_disambiguation_on_ambiguous_prompt()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-revise-ambig-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let wait_idle = |handle: &AgentHandle, sid: &str| {
        super::router_tests::common::wait_until(
            std::time::Duration::from_secs(5),
            || !handle.session_status(sid).is_busy(),
            &format!("session {sid} remained busy"),
        );
    };
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    handle
        .submit_chat(
            201,
            "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27",
        )
        .unwrap();
    wait_idle(&handle, &sid);
    handle
        .submit_chat(
            202,
            "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
        )
        .unwrap();
    wait_idle(&handle, &sid);

    handle
        .submit_chat(203, "把刚才那份的报价改成 32 万元。")
        .expect("ambiguous submit parks disambiguation card");
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::WaitingForUser
    );
    let cards = handle.session_pending_cards(&sid);
    assert!(
        cards.iter().any(|card| matches!(
            card,
            flowy_agent_core::PendingCard::Disambiguation { card_id, .. }
                if !card_id.is_empty()
        )),
        "ambiguous follow-up must park PendingCard::Disambiguation, got {cards:?}"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn queued_disambiguation_does_not_starve_other_sessions_and_multicard_resolves_sequentially()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-disambig-queue-multicard-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();
    let wait_idle = |handle: &AgentHandle, sid: &str| {
        super::router_tests::common::wait_until(
            std::time::Duration::from_secs(5),
            || !handle.session_status(sid).is_busy(),
            &format!("session {sid} remained busy"),
        );
    };
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid_a = handle.create_home_session().unwrap();
    handle
        .submit_chat(
            301,
            "请帮青禾项目做一份报价表和三页青禾项目报价汇报.pptx，报价 30 万元，汇报日期 2026-11-27",
        )
        .unwrap();
    wait_idle(&handle, &sid_a);
    handle
        .submit_chat(
            302,
            "保留青禾项目报价汇报.pptx，另做一份三页的青禾项目内部讨论稿.pptx",
        )
        .unwrap();
    wait_idle(&handle, &sid_a);

    // Queue an ambiguous follow-up on session A AND an independent task
    // for a new session (no active selection). Autonomous drain must park A
    // on disambiguation and STILL drain the independent receipt cleanly.
    let r_ambig = handle
        .accept_deferred("把刚才那份的报价改成 32 万元。")
        .expect("accept ambiguous");
    handle.clear_active().unwrap();
    let r_other = handle
        .accept_deferred("总结一下今天的会议纪要")
        .expect("accept independent");
    handle.set_autonomous_drain(true);

    super::router_tests::common::wait_until(
        std::time::Duration::from_secs(5),
        || {
            handle.session_status(&sid_a) == super::TurnStatus::WaitingForUser
                && handle.receipt_state(&r_other.id)
                    == Some(flowy_agent_core::ReceiptState::Completed)
        },
        "session A parks on disambiguation while independent receipt completes",
    );
    assert_eq!(
        handle.receipt_state(&r_ambig.id),
        Some(flowy_agent_core::ReceiptState::Completed)
    );
    assert_eq!(
        handle.session_status(&sid_a),
        super::TurnStatus::WaitingForUser
    );
    assert_eq!(
        handle.receipt_state(&r_other.id),
        Some(flowy_agent_core::ReceiptState::Completed),
        "parking a disambiguation card must not starve queued receipts for other sessions"
    );

    // Park a second card on session A and verify resolving card #1 keeps
    // WaitingForUser (`resumed: false`) instead of launching a turn while
    // card #2 is still pending.
    let first_card = handle.session_pending_cards(&sid_a)[0].clone();
    let flowy_agent_core::PendingCard::Disambiguation {
        card_id: first_id,
        options,
        ..
    } = &first_card
    else {
        panic!("expected disambiguation card, got {first_card:?}");
    };
    let first_id = first_id.clone();
    let first_opt = options[0].object_id.clone();
    let engine = super::lock(&handle.inner.engine).clone().unwrap();
    engine
        .park_pending_card(
            &sid_a,
            flowy_agent_core::PendingCard::ToolApproval {
                card_id: "card-second-approval".into(),
                created_at_ms: 99,
                tool_name: "bash".into(),
                target_summary: "bash".into(),
                args_hash: "hash-second".into(),
                risk_reason: "risk".into(),
                command_preview: "rm -rf ./deliverables".into(),
            },
            None,
        )
        .unwrap();
    let outcome = handle
        .apply_card_action(super::CardAction::ResolveCard {
            session_id: sid_a.clone(),
            card_id: first_id.clone(),
            selection: super::CardSelection::Disambiguate {
                object_ids: vec![first_opt],
            },
        })
        .expect("resolve first of two cards");
    assert_eq!(
        outcome,
        super::CardActionOutcome::CardResolved {
            card_id: first_id,
            resumed: false,
        }
    );
    assert_eq!(
        handle.session_status(&sid_a),
        super::TurnStatus::WaitingForUser
    );
    assert_eq!(handle.session_pending_cards(&sid_a).len(), 1);

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rename_pin_archive_survive_index_deletion_and_history_rebuild() {
    let root = std::env::temp_dir()
        .join(format!("flowy-rename-pin-archive-{}", next_stamp()));
    let cfg = || LlmConfig {
        api_key: None,
        ..LlmConfig::default()
    };
    let handle = AgentHandle::with_config(root.clone(), cfg());

    let sid_a = handle.create_session().unwrap();
    let sid_b = handle.create_session().unwrap();
    assert_eq!(
        handle.rename_session(&sid_a, "   "),
        Err("chat.rename_empty")
    );
    handle.rename_session(&sid_a, "Q3 销售复盘").unwrap();
    handle.set_session_pinned(&sid_a, true).unwrap();
    handle.set_session_archived(&sid_b, true).unwrap();

    let listed = handle.list_sessions();
    assert_eq!(listed[0].id, sid_a, "pinned session must sort first");
    assert_eq!(listed[0].title, "Q3 销售复盘");
    assert!(listed[0].pinned && !listed[0].archived);
    let b_row = listed.iter().find(|s| s.id == sid_b).unwrap();
    assert!(!b_row.pinned && b_row.archived);
    drop(handle);

    // Falsification test (Attack Point #2): delete derived index.json and
    // boot purely from authoritative history.json.
    let _ = std::fs::remove_file(crate::index::SessionIndex::path(&root));
    let rebooted = AgentHandle::with_config(root.clone(), cfg());

    let restored = rebooted.list_sessions();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0].id, sid_a);
    assert_eq!(restored[0].title, "Q3 销售复盘");
    assert!(restored[0].pinned && !restored[0].archived);
    let b_restored = restored.iter().find(|s| s.id == sid_b).unwrap();
    assert!(!b_restored.pinned && b_restored.archived);

    drop(rebooted);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn search_sessions_and_preview_strip_markdown_and_match_body() {
    let root = std::env::temp_dir()
        .join(format!("flowy-search-sessions-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );

    let sid_weather = handle.create_session().unwrap();
    handle.rename_session(&sid_weather, "今日天气").unwrap();
    let sid_deck = handle.create_session().unwrap();
    handle.rename_session(&sid_deck, "季度汇报 PPT").unwrap();
    handle.set_session_pinned(&sid_deck, true).unwrap();

    {
        let mut live = super::lock(&handle.inner.state.live);
        live.get_mut(&sid_weather).unwrap().projection.lines.push(
            ChatLine::Assistant {
                text: "北京现在**只有 1.2 ℃**、体感偏冷，记得穿外套。".into(),
                message_id: None,
            },
        );
        live.get_mut(&sid_deck).unwrap().projection.lines.push(
            ChatLine::Assistant {
                text: "已生成 [Q3 销售汇报](file:///deck.pptx) 共 12 页。"
                    .into(),
                message_id: None,
            },
        );
    }

    let preview = handle.session_preview(&sid_weather).unwrap();
    assert!(
        !preview.contains("**"),
        "preview must strip raw markdown bold markers: {preview}"
    );
    assert!(preview.contains("只有 1.2 ℃"));

    let body_hits = handle.search_sessions("体感偏冷", 10);
    assert_eq!(body_hits.len(), 1);
    assert_eq!(body_hits[0].session_id, sid_weather);
    assert!(
        body_hits[0]
            .snippet
            .as_deref()
            .is_some_and(|s| s.contains("体感偏冷") && !s.contains("**"))
    );

    let title_hits = handle.search_sessions("季度汇报", 10);
    assert_eq!(title_hits.len(), 1);
    assert_eq!(title_hits[0].session_id, sid_deck);
    assert!(title_hits[0].pinned);

    let empty_hits = handle.search_sessions("", 10);
    assert_eq!(
        empty_hits[0].session_id, sid_deck,
        "pinned session leads empty query"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn manual_rename_locks_out_pending_auto_title_and_bounds_retries() {
    let root = std::env::temp_dir()
        .join(format!("flowy-auto-title-lockout-{}", next_stamp()));
    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );

    let sid = handle.create_session().unwrap();
    if let Some(session) = super::lock(&handle.inner.state.live).get_mut(&sid) {
        session.auto_title_pending = true;
        session.auto_title_attempts = 1;
    }
    handle.rename_session(&sid, "手写最终标题").unwrap();
    let (title, titled, pending, in_flight) = {
        let live = super::lock(&handle.inner.state.live);
        let session = live.get(&sid).unwrap();
        let out = (
            session.title.clone(),
            session.titled,
            session.auto_title_pending,
            session.auto_title_in_flight,
        );
        drop(live);
        out
    };
    assert_eq!(title, "手写最终标题");
    assert!(titled);
    assert!(!pending);
    assert!(!in_flight);

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_work_during_deferred_error_flush_stays_stopped_not_failed() {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-deferred-error-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    let wid = "w-deferred-cancel";
    let sub_id = "submission-deferred-1";
    let now = super::now_ms();
    {
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        engine
            .create_session_with_role(
                wid.into(),
                now,
                SessionOrigin::Home,
                None,
                flowy_agent_core::SessionRole::Worker,
                Some(router_id.clone()),
                flowy_agent_core::WorkAccessMode::ReadOnly,
            )
            .unwrap();
    }
    drop(handle);

    let mut index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    let mut rec = index.get(wid).expect("worker session").clone();
    rec.status = TurnState::Error {
        message: "chat.status_error".into(),
    };
    rec.messages.push(Message {
        id: sub_id.into(),
        role: Role::User,
        content: vec![ContentBlock::text("抓取今日新闻")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    rec.submission_outcomes.insert(
        sub_id.into(),
        flowy_agent_core::SubmissionOutcome::Failed {
            message: "503".into(),
        },
    );
    index.upsert(rec);
    index.save(&root).expect("save history");

    let queue = AcceptanceQueue::new(root.clone());
    let rcpt = queue.accept(Some(wid), "抓取今日新闻", now).unwrap();
    queue.take(&rcpt.id, "att-1", now, 60_000).unwrap().unwrap();
    assert!(queue.release(&rcpt.id, "att-1", now, 60_000).unwrap());

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    // Simulate the post-`turn.await` / pre-`DeferredTerminalGuard::drop` window:
    // engine is idle, receipt is Retrying, live status is still Running, and
    // `deferred_terminal_statuses` stages `TurnStatus::Error`.
    lock(&reopened.inner.state.live)
        .get_mut(wid)
        .expect("hydrated worker")
        .status = super::TurnStatus::Running;
    let gen1 = reopened.inner.state.arm_deferred_terminal_status(wid);
    assert!(reopened.inner.state.stage_deferred_terminal_status(
        wid,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    ));

    let stop = reopened.cancel_work(&router_id, wid).unwrap();
    assert_eq!(stop.outcome, "cancelled");
    assert_eq!(stop.cancelled_receipt_ids, vec![rcpt.id.clone()]);
    assert_eq!(
        reopened.receipt_state(&rcpt.id),
        Some(ReceiptState::Cancelled)
    );

    // Late `DeferredTerminalGuard::drop` (including a pre-popped Error or
    // superseded Completed status) must never clobber `TurnStatus::Stopped`
    // or emit a contradictory `SessionResultSettled`.
    let _ = reopened.drain_updates();
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(wid, gen1);
    let gen2 = reopened.inner.state.arm_deferred_terminal_status(wid);
    reopened.inner.state.stage_deferred_terminal_status(
        wid,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(wid, gen2);
    let gen3 = reopened.inner.state.arm_deferred_terminal_status(wid);
    reopened
        .inner
        .state
        .stage_deferred_terminal_status(wid, super::TurnStatus::Completed);
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(wid, gen3);
    let updates = reopened.drain_updates();
    assert!(
        !updates.iter().any(|u| matches!(
            u,
            super::AgentUpdate::SessionResultSettled { session_id } if session_id == wid
        )),
        "stopped session must never emit SessionResultSettled"
    );

    assert_eq!(reopened.session_status(wid), super::TurnStatus::Stopped);
    let eng = lock(&reopened.inner.engine).clone().expect("engine");
    assert_eq!(
        eng.session(wid)
            .expect("worker")
            .submission_outcomes
            .get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );
    let works = reopened.child_works(&router_id);
    let worker = works.iter().find(|w| w.work_id == wid).expect("child work");
    assert_eq!(worker.state, super::ChildWorkState::Stopped);

    drop(eng);
    drop(reopened);

    // Cold restart must preserve durable `Stopped` + `Aborted` without
    // bouncing back to `TurnState::Error` / `ChildWorkState::Failed`.
    let after_restart = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        after_restart.session_status(wid),
        super::TurnStatus::Stopped
    );
    let restarted_eng =
        lock(&after_restart.inner.engine).clone().expect("engine");
    let restarted_rec = restarted_eng.session(wid).expect("worker");
    assert_eq!(restarted_rec.status, TurnState::Stopped);
    assert_eq!(
        restarted_rec.submission_outcomes.get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );
    let restarted_works = after_restart.child_works(&router_id);
    let restarted_worker = restarted_works
        .iter()
        .find(|w| w.work_id == wid)
        .expect("restarted child work");
    assert_eq!(restarted_worker.state, super::ChildWorkState::Stopped);

    drop(restarted_eng);
    drop(after_restart);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_work_during_deferred_completed_flush_stays_completed() {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-deferred-completed-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    let wid = "w-deferred-completed";
    let sub_id = "submission-completed-1";
    let now = super::now_ms();
    {
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        engine
            .create_session_with_role(
                wid.into(),
                now,
                SessionOrigin::Home,
                None,
                flowy_agent_core::SessionRole::Worker,
                Some(router_id.clone()),
                flowy_agent_core::WorkAccessMode::ReadOnly,
            )
            .unwrap();
    }
    drop(handle);

    let mut index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    let mut rec = index.get(wid).expect("worker session").clone();
    rec.status = TurnState::Completed;
    rec.messages.push(Message {
        id: sub_id.into(),
        role: Role::User,
        content: vec![ContentBlock::text("查询天气")],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    rec.submission_outcomes.insert(
        sub_id.into(),
        flowy_agent_core::SubmissionOutcome::Completed,
    );
    index.upsert(rec);
    index.save(&root).expect("save history");

    let queue = AcceptanceQueue::new(root.clone());
    let rcpt = queue.accept(Some(wid), "查询天气", now).unwrap();
    queue.take(&rcpt.id, "att-1", now, 60_000).unwrap().unwrap();

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    lock(&reopened.inner.state.live)
        .get_mut(wid)
        .expect("hydrated worker")
        .status = super::TurnStatus::Running;
    let gen_done = reopened.inner.state.arm_deferred_terminal_status(wid);
    reopened
        .inner
        .state
        .stage_deferred_terminal_status(wid, super::TurnStatus::Completed);
    let _ = reopened.drain_updates();

    let stop = reopened.cancel_work(&router_id, wid).unwrap();
    assert_eq!(stop.outcome, "already_settled");
    assert_eq!(stop.status, super::TurnStatus::Completed.key());
    assert_eq!(stop.cancelled_receipt_ids, Vec::<String>::new());
    assert_ne!(
        reopened.receipt_state(&rcpt.id),
        Some(ReceiptState::Cancelled)
    );

    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(wid, gen_done);
    assert_eq!(reopened.session_status(wid), super::TurnStatus::Completed);
    let updates = reopened.drain_updates();
    assert!(
        updates.iter().any(|u| matches!(
            u,
            super::AgentUpdate::SessionResultSettled { session_id } if session_id == wid
        )),
        "completed worker flush must emit SessionResultSettled"
    );
    let eng = lock(&reopened.inner.engine).clone().expect("engine");
    let saved = eng.session(wid).expect("worker");
    assert_eq!(saved.status, TurnState::Completed);
    assert_eq!(
        saved.submission_outcomes.get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Completed)
    );

    drop(eng);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

fn persist_failed_session_fixture(
    root: &std::path::Path,
    session_id: &str,
    sub_id: &str,
    prompt: &str,
) {
    let mut index =
        flowy_agent_core::SessionIndex::load(root).expect("load history");
    let mut rec = index.get(session_id).expect("session").clone();
    rec.status = TurnState::Error {
        message: "chat.status_error".into(),
    };
    rec.messages.push(Message {
        id: sub_id.into(),
        role: Role::User,
        content: vec![ContentBlock::text(prompt)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    });
    rec.submission_outcomes.insert(
        sub_id.into(),
        flowy_agent_core::SubmissionOutcome::Failed {
            message: "503".into(),
        },
    );
    index.upsert(rec);
    index.save(root).expect("save history");
}

#[test]
fn cancel_task_session_during_deferred_error_persists_stopped_across_restart() {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-session-deferred-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    let sub_id = "submission-session-deferred-1";
    drop(handle);

    persist_failed_session_fixture(&root, &sid, sub_id, "排查日志");

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    lock(&reopened.inner.state.live)
        .get_mut(&sid)
        .expect("hydrated session")
        .status = super::TurnStatus::Running;
    let gen1 = reopened.inner.state.arm_deferred_terminal_status(&sid);
    reopened.inner.state.stage_deferred_terminal_status(
        &sid,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );

    let outcome = reopened
        .cancel_task(super::TaskTarget::Session(sid.clone()))
        .unwrap();
    assert_eq!(outcome, super::CancelOutcome::Cancelled);

    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid, gen1);
    let gen2 = reopened.inner.state.arm_deferred_terminal_status(&sid);
    reopened.inner.state.stage_deferred_terminal_status(
        &sid,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid, gen2);

    assert_eq!(reopened.session_status(&sid), super::TurnStatus::Stopped);
    {
        let eng = lock(&reopened.inner.engine).clone().expect("engine");
        let rec = eng.session(&sid).expect("session");
        assert_eq!(rec.status, TurnState::Stopped);
        assert_eq!(
            rec.submission_outcomes.get(sub_id),
            Some(&flowy_agent_core::SubmissionOutcome::Aborted)
        );
    }
    drop(reopened);

    let after_restart = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        after_restart.session_status(&sid),
        super::TurnStatus::Stopped
    );
    let eng = lock(&after_restart.inner.engine).clone().expect("engine");
    let rec = eng.session(&sid).expect("restarted session");
    assert_eq!(rec.status, TurnState::Stopped);
    assert_eq!(
        rec.submission_outcomes.get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );

    drop(eng);
    drop(after_restart);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_work_during_deferred_error_with_dead_receipt_persists_stopped() {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-work-dead-rcpt-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    let wid = "w-deferred-dead-rcpt";
    let sub_id = "submission-dead-rcpt-1";
    let now = super::now_ms();
    {
        let engine = lock(&handle.inner.engine).clone().expect("engine");
        engine
            .create_session_with_role(
                wid.into(),
                now,
                SessionOrigin::Home,
                None,
                flowy_agent_core::SessionRole::Worker,
                Some(router_id.clone()),
                flowy_agent_core::WorkAccessMode::ReadOnly,
            )
            .unwrap();
    }
    drop(handle);

    persist_failed_session_fixture(&root, wid, sub_id, "抓取财报");
    // Bury a real Dead receipt on disk so `cancel_receipts_for_sessions` skips
    // it (`cancelled_receipt_ids` stays empty) while `cancel_session_locked`
    // must still persist `TurnState::Stopped` + `SubmissionOutcome::Aborted`.
    let queue = AcceptanceQueue::new(root.clone());
    let dead_rcpt = queue.accept(Some(wid), "抓取财报", now).unwrap();
    queue
        .take(&dead_rcpt.id, "att-dead", now, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(&dead_rcpt.id, "att-dead", wid, sub_id, now)
            .unwrap()
    );
    assert!(queue.give_up(&dead_rcpt.id, "att-dead", now).unwrap());

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        reopened.receipt_state(&dead_rcpt.id),
        Some(ReceiptState::Dead)
    );
    lock(&reopened.inner.state.live)
        .get_mut(wid)
        .expect("hydrated worker")
        .status = super::TurnStatus::Running;
    let gen_dead = reopened.inner.state.arm_deferred_terminal_status(wid);
    reopened.inner.state.stage_deferred_terminal_status(
        wid,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );

    let stop = reopened.cancel_work(&router_id, wid).unwrap();
    assert_eq!(stop.outcome, "cancelled");
    assert_eq!(stop.status, super::TurnStatus::Stopped.key());
    assert_eq!(stop.cancelled_receipt_ids, Vec::<String>::new());

    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(wid, gen_dead);
    drop(reopened);

    let after_restart = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        after_restart.session_status(wid),
        super::TurnStatus::Stopped
    );
    let eng = lock(&after_restart.inner.engine).clone().expect("engine");
    let rec = eng.session(wid).expect("restarted worker");
    assert_eq!(rec.status, TurnState::Stopped);
    assert_eq!(
        rec.submission_outcomes.get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );
    let works = after_restart.child_works(&router_id);
    let worker = works.iter().find(|w| w.work_id == wid).expect("child work");
    assert_eq!(worker.state, super::ChildWorkState::Stopped);

    drop(eng);
    drop(after_restart);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_task_receipt_during_deferred_error_stops_session_without_touching_active_sibling()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-rcpt-deferred-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid_err = handle.create_home_session().unwrap();
    let sid_done = handle.create_home_session().unwrap();
    let sub_err = "submission-rcpt-err-1";
    let sub_done = "submission-rcpt-done-1";
    let now = super::now_ms();
    drop(handle);

    persist_failed_session_fixture(&root, &sid_err, sub_err, "整理简报");
    {
        let mut index =
            flowy_agent_core::SessionIndex::load(&root).expect("load history");
        let mut rec = index.get(&sid_done).expect("done session").clone();
        rec.status = TurnState::Completed;
        rec.messages.push(Message {
            id: sub_done.into(),
            role: Role::User,
            content: vec![ContentBlock::text("汇总天气")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.submission_outcomes.insert(
            sub_done.into(),
            flowy_agent_core::SubmissionOutcome::Completed,
        );
        index.upsert(rec);
        index.save(&root).expect("save history");
    }

    let queue = AcceptanceQueue::new(root.clone());
    let retrying_rcpt = queue.accept(Some(&sid_err), "整理简报", now).unwrap();
    queue
        .take(&retrying_rcpt.id, "att-1", now, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(&retrying_rcpt.id, "att-1", &sid_err, sub_err, now)
            .unwrap()
    );
    assert!(
        queue
            .release(&retrying_rcpt.id, "att-1", now, 60_000)
            .unwrap()
    );
    let queued_sibling = queue
        .accept(Some(&sid_err), "后续追加问题", now + 1)
        .unwrap();
    let bounced_unbound_sibling = queue
        .accept(Some(&sid_err), "忙时退回的未绑定回执", now + 2)
        .unwrap();
    queue
        .take(&bounced_unbound_sibling.id, "att-bounce", now + 2, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .release(&bounced_unbound_sibling.id, "att-bounce", now + 2, 60_000)
            .unwrap()
    );
    let older_other_sub_rcpt = queue
        .accept(Some(&sid_err), "更早一轮的重试回执", now + 3)
        .unwrap();
    queue
        .take(&older_other_sub_rcpt.id, "att-old", now + 3, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(
                &older_other_sub_rcpt.id,
                "att-old",
                &sid_err,
                "submission-older-other",
                now + 3
            )
            .unwrap()
    );
    assert!(
        queue
            .release(&older_other_sub_rcpt.id, "att-old", now + 3, 60_000)
            .unwrap()
    );
    let active_guard_rcpt = queue
        .accept(Some(&sid_err), "模拟活跃 claim 保护窗口", now + 4)
        .unwrap();
    queue
        .take(&active_guard_rcpt.id, "att-guard", now + 4, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(
                &active_guard_rcpt.id,
                "att-guard",
                &sid_err,
                sub_err,
                now + 4
            )
            .unwrap()
    );
    assert!(
        queue
            .release(&active_guard_rcpt.id, "att-guard", now + 4, 60_000)
            .unwrap()
    );
    let done_rcpt = queue.accept(Some(&sid_done), "汇总天气", now).unwrap();
    queue
        .take(&done_rcpt.id, "att-1", now, 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(&done_rcpt.id, "att-1", &sid_done, sub_done, now)
            .unwrap()
    );
    assert!(queue.release(&done_rcpt.id, "att-1", now, 60_000).unwrap());

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    {
        let mut live = lock(&reopened.inner.state.live);
        live.get_mut(&sid_err).expect("err session").status =
            super::TurnStatus::Running;
        live.get_mut(&sid_done).expect("done session").status =
            super::TurnStatus::Running;
    }
    let gen_err = reopened.inner.state.arm_deferred_terminal_status(&sid_err);
    reopened.inner.state.stage_deferred_terminal_status(
        &sid_err,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );
    let gen_done = reopened.inner.state.arm_deferred_terminal_status(&sid_done);
    reopened.inner.state.stage_deferred_terminal_status(
        &sid_done,
        super::TurnStatus::Completed,
    );

    // 1. Cancelling an unattempted queued sibling receipt must NOT disturb the
    //    earlier turn's deferred window.
    let cancel_sibling = reopened
        .cancel_task(super::TaskTarget::Receipt(queued_sibling.id.clone()))
        .unwrap();
    assert_eq!(cancel_sibling, super::CancelOutcome::Cancelled);
    assert_eq!(
        reopened.receipt_state(&queued_sibling.id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        reopened.session_status(&sid_err),
        super::TurnStatus::Running
    );
    assert!(
        lock(&reopened.inner.state.deferred_terminal_statuses)
            .contains_key(&sid_err)
    );

    // 2. Cancelling a busy-bounced unbound sibling (`attempts == 1`, no bind)
    //    or an older retrying receipt bound to a different submission must NOT
    //    hijack `sid_err`'s deferred error window.
    assert_eq!(
        reopened
            .cancel_task(super::TaskTarget::Receipt(
                bounced_unbound_sibling.id.clone()
            ))
            .unwrap(),
        super::CancelOutcome::Cancelled
    );
    assert_eq!(
        reopened.receipt_state(&bounced_unbound_sibling.id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        reopened
            .cancel_task(super::TaskTarget::Receipt(
                older_other_sub_rcpt.id.clone()
            ))
            .unwrap(),
        super::CancelOutcome::Cancelled
    );
    assert_eq!(
        reopened.receipt_state(&older_other_sub_rcpt.id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        reopened.session_status(&sid_err),
        super::TurnStatus::Running
    );
    assert!(
        lock(&reopened.inner.state.deferred_terminal_statuses)
            .contains_key(&sid_err)
    );

    // 3. When `active_claims` holds another active claim for `sid_err`,
    //    cancelling an unrelated receipt must NOT settle `sid_err`.
    lock(&reopened.inner.state.active_claims).insert(
        "rcpt-sibling-active".into(),
        super::AcceptedClaim {
            receipt_id: "rcpt-sibling-active".into(),
            attempt_id: "att-sibling-active".into(),
            session_id: sid_err.clone(),
            submission_id: sub_err.into(),
            attempts: 1,
            expected_task_version: None,
            expected_deliverables: Vec::new(),
            expected_write_paths: Vec::new(),
            dependency_context: None,
            attribution: flowy_agent_core::SubmissionAttribution::default(),
            structured_submission: None,
            heartbeat_cancel: CancelToken::new(),
        },
    );
    assert_eq!(
        reopened
            .cancel_task(super::TaskTarget::Receipt(
                active_guard_rcpt.id.clone()
            ))
            .unwrap(),
        super::CancelOutcome::Cancelled
    );
    assert_eq!(
        reopened.receipt_state(&active_guard_rcpt.id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        reopened.session_status(&sid_err),
        super::TurnStatus::Running
    );
    assert!(
        lock(&reopened.inner.state.deferred_terminal_statuses)
            .contains_key(&sid_err)
    );
    lock(&reopened.inner.state.active_claims).remove("rcpt-sibling-active");

    // 4. Cancelling a Retrying receipt whose session has a deferred Completed
    //    status must never clobber Completed.
    let cancel_done_rcpt = reopened
        .cancel_task(super::TaskTarget::Receipt(done_rcpt.id))
        .unwrap();
    assert_eq!(cancel_done_rcpt, super::CancelOutcome::Cancelled);
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid_done, gen_done);
    assert_eq!(
        reopened.session_status(&sid_done),
        super::TurnStatus::Completed
    );

    // 5. Cancelling the owning bound Retrying receipt in the post-`finish_accepted`
    //    / pre-`DeferredTerminalGuard::drop` window must settle the session to
    //    `Stopped` + durable `TurnState::Stopped` / `SubmissionOutcome::Aborted`.
    let cancel_retrying = reopened
        .cancel_task(super::TaskTarget::Receipt(retrying_rcpt.id.clone()))
        .unwrap();
    assert_eq!(cancel_retrying, super::CancelOutcome::Cancelled);
    assert_eq!(
        reopened.receipt_state(&retrying_rcpt.id),
        Some(ReceiptState::Cancelled)
    );
    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid_err, gen_err);
    assert_eq!(
        reopened.session_status(&sid_err),
        super::TurnStatus::Stopped
    );
    drop(reopened);

    let after_restart = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        after_restart.session_status(&sid_err),
        super::TurnStatus::Stopped
    );
    let eng = lock(&after_restart.inner.engine).clone().expect("engine");
    let rec_err = eng.session(&sid_err).expect("restarted err session");
    assert_eq!(rec_err.status, TurnState::Stopped);
    assert_eq!(
        rec_err.submission_outcomes.get(sub_err),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );
    let rec_done = eng.session(&sid_done).expect("restarted done session");
    assert_eq!(rec_done.status, TurnState::Completed);

    drop(eng);
    drop(after_restart);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cancel_task_session_during_deferred_error_preserves_router_pending_cards() {
    let root = std::env::temp_dir()
        .join(format!("flowy-cancel-router-cards-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    let sub_id = "submission-router-card-1";
    {
        let eng = lock(&handle.inner.engine).clone().expect("engine");
        let card = super::PendingCard::ToolApproval {
            card_id: "router-parked-card-1".into(),
            created_at_ms: 100,
            tool_name: "bash".into(),
            target_summary: "bash".into(),
            args_hash: "b".repeat(64),
            risk_reason: "destructive".into(),
            command_preview: "rm -rf ./tmp".into(),
        };
        eng.park_pending_card(&router_id, card, None).unwrap();
    }
    drop(handle);

    persist_failed_session_fixture(&root, &router_id, sub_id, "继续执行");

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    lock(&reopened.inner.state.live)
        .get_mut(&router_id)
        .expect("hydrated router")
        .status = super::TurnStatus::Running;
    let gen_router = reopened
        .inner
        .state
        .arm_deferred_terminal_status(&router_id);
    reopened.inner.state.stage_deferred_terminal_status(
        &router_id,
        super::TurnStatus::Error {
            message: "chat.status_error".into(),
        },
    );

    let outcome = reopened
        .cancel_task(super::TaskTarget::Session(router_id.clone()))
        .unwrap();
    assert_eq!(outcome, super::CancelOutcome::Cancelled);

    reopened
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&router_id, gen_router);
    assert_eq!(
        reopened.session_status(&router_id),
        super::TurnStatus::WaitingForUser
    );
    {
        let eng = lock(&reopened.inner.engine).clone().expect("engine");
        let rec = eng.session(&router_id).expect("router");
        assert_eq!(rec.status, TurnState::WaitingForUser);
        assert_eq!(rec.pending_cards.len(), 1);
        assert_eq!(rec.pending_cards[0].card_id(), "router-parked-card-1");
        assert_eq!(
            rec.submission_outcomes.get(sub_id),
            Some(&flowy_agent_core::SubmissionOutcome::Aborted)
        );
    }
    drop(reopened);

    let after_restart = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        after_restart.session_status(&router_id),
        super::TurnStatus::WaitingForUser
    );
    let eng = lock(&after_restart.inner.engine).clone().expect("engine");
    let rec = eng.session(&router_id).expect("restarted router");
    assert_eq!(rec.status, TurnState::WaitingForUser);
    assert_eq!(rec.pending_cards.len(), 1);
    assert_eq!(rec.pending_cards[0].card_id(), "router-parked-card-1");
    assert_eq!(
        rec.submission_outcomes.get(sub_id),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );

    drop(eng);
    drop(after_restart);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn w29a_cold_restart_preserves_durable_error_status_with_parked_cards() {
    let root = std::env::temp_dir()
        .join(format!("flowy-w29a-cold-err-card-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    let sub_id = "submission-w29a-err-card-1";
    {
        let eng = lock(&handle.inner.engine).clone().expect("engine");
        let card = super::PendingCard::ToolApproval {
            card_id: "router-parked-card-err".into(),
            created_at_ms: 100,
            tool_name: "bash".into(),
            target_summary: "bash".into(),
            args_hash: "c".repeat(64),
            risk_reason: "destructive".into(),
            command_preview: "rm -rf ./tmp".into(),
        };
        eng.park_pending_card(&router_id, card, None).unwrap();
    }
    drop(handle);

    persist_failed_session_fixture(&root, &router_id, sub_id, "继续执行");

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let eng = lock(&reopened.inner.engine).clone().expect("engine");
    let rec = eng.session(&router_id).expect("router record");
    assert!(
        matches!(rec.status, TurnState::Error { .. }),
        "durable status must remain Error: {:?}",
        rec.status
    );
    assert!(
        matches!(
            reopened.session_status(&router_id),
            super::TurnStatus::Error { .. }
        ),
        "live status after cold restart must agree with durable Error rather than flipping to WaitingForUser: {:?}",
        reopened.session_status(&router_id)
    );

    drop(eng);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn w29a_deferred_terminal_guard_generation_isolates_turn1_drop_from_turn2() {
    let root = std::env::temp_dir()
        .join(format!("flowy-w29a-gen-guard-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid = handle.create_home_session().unwrap();
    lock(&handle.inner.state.live)
        .get_mut(&sid)
        .expect("session")
        .status = super::TurnStatus::Running;

    // Turn 1 arms generation 1, then Turn 2 starts and arms generation 2
    // before Turn 1's async task drops its DeferredTerminalGuard.
    let gen1 = handle.inner.state.arm_deferred_terminal_status(&sid);
    let gen2 = handle.inner.state.arm_deferred_terminal_status(&sid);
    assert!(gen2 > gen1, "turn generation must be strictly monotonic");
    assert!(handle.inner.state.stage_deferred_terminal_status(
        &sid,
        super::TurnStatus::Completed,
    ));

    // Late Turn 1 drop MUST NOT pop or flush Turn 2's deferred status slot.
    handle
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid, gen1);
    assert_eq!(
        handle.session_status(&sid),
        super::TurnStatus::Running,
        "late Turn 1 drop must not flush Turn 2 early"
    );
    assert!(
        handle.inner.state.is_deferred_completed(&sid),
        "Turn 2 deferred slot must remain intact after stale Turn 1 drop"
    );

    // Turn 2's matching generation flush settles cleanly to Completed.
    handle
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&sid, gen2);
    assert_eq!(handle.session_status(&sid), super::TurnStatus::Completed);

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn w29a_stop_settled_waiting_for_user_preserves_live_and_clears_deferred() {
    use flowy_agent_core::TurnObserver as _;

    let root = std::env::temp_dir()
        .join(format!("flowy-w29a-stop-wait-{}", next_stamp()));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let router_id = handle.create_router_session().unwrap();
    lock(&handle.inner.state.live)
        .get_mut(&router_id)
        .expect("router live")
        .status = super::TurnStatus::Stopping;
    let turn_gen = handle.inner.state.arm_deferred_terminal_status(&router_id);

    let observer = super::observer::UiObserver {
        state: Arc::clone(&handle.inner.state),
    };
    observer.stop_settled_waiting_for_user(
        &router_id,
        &flowy_agent_core::StopHandoffManifest::default(),
    );

    assert_eq!(
        handle.session_status(&router_id),
        super::TurnStatus::WaitingForUser,
        "stop_settled_waiting_for_user must settle live status directly to WaitingForUser"
    );
    // Subsequent DeferredTerminalGuard flush must NOT clobber WaitingForUser.
    handle
        .inner
        .state
        .flush_deferred_terminal_status_for_generation(&router_id, turn_gen);
    assert_eq!(
        handle.session_status(&router_id),
        super::TurnStatus::WaitingForUser
    );
    let has_stopped_line = lock(&handle.inner.state.live)
        .get(&router_id)
        .expect("router live")
        .projection
        .lines
        .iter()
        .any(|line| {
            matches!(
                line,
                super::ChatLine::Status { text }
                    if text == super::TurnStatus::Stopped.key()
            )
        });
    assert!(
        !has_stopped_line,
        "stop_settled_waiting_for_user must not append a bogus Stopped status banner"
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn cold_restart_reconciles_cancelled_stopped_over_stale_index_error() {
    let root = std::env::temp_dir().join(format!(
        "flowy-cold-restart-cancel-stopped-{}",
        next_stamp()
    ));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid_cancelled = handle.create_home_session().unwrap();
    let sid_completed = handle.create_home_session().unwrap();
    let sid_rerun = handle.create_home_session().unwrap();
    let sid_rerun_error = handle.create_home_session().unwrap();
    drop(handle);

    let sub_cancelled = "submission-cold-cancel-1";
    let sub_completed = "submission-cold-complete-1";
    let sub_rerun_1 = "submission-cold-rerun-1";
    let sub_rerun_err_1 = "submission-cold-rerun-err-1";

    // Simulate crash between `lifecycle_runner.rs:337` (`settle_deferred_error_cancel`
    // persisted `TurnState::Stopped` + `Aborted` to `history.json`) and
    // `lifecycle_runner.rs:382` (`persist_index`), leaving `index.json` at the
    // eager `TurnStatus::Error` written by `observer.rs:804` (`finish_session_settle`).
    let mut core_index =
        flowy_agent_core::SessionIndex::load(&root).expect("load history");
    {
        let mut rec = core_index
            .get(&sid_cancelled)
            .expect("cancelled session")
            .clone();
        rec.status = TurnState::Stopped;
        rec.updated_at = 2_000;
        rec.messages.push(Message {
            id: sub_cancelled.into(),
            role: Role::User,
            content: vec![ContentBlock::text("排查日志")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.submission_outcomes.insert(
            sub_cancelled.into(),
            flowy_agent_core::SubmissionOutcome::Aborted,
        );
        core_index.upsert(rec);
    }
    {
        let mut rec = core_index
            .get(&sid_completed)
            .expect("completed session")
            .clone();
        rec.status = TurnState::Completed;
        rec.updated_at = 2_000;
        rec.messages.push(Message {
            id: sub_completed.into(),
            role: Role::User,
            content: vec![ContentBlock::text("生成报告")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.messages.push(Message {
            id: "assistant-cold-complete-1".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("报告已完成")],
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "test-model".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        core_index.upsert(rec);
    }
    {
        let mut rec =
            core_index.get(&sid_rerun).expect("rerun session").clone();
        rec.status = TurnState::Completed;
        rec.updated_at = 2_000;
        rec.messages.push(Message {
            id: sub_rerun_1.into(),
            role: Role::User,
            content: vec![ContentBlock::text("第一轮")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.messages.push(Message {
            id: "assistant-cold-rerun-1".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("第一轮完成")],
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "test-model".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        core_index.upsert(rec);
    }
    {
        let mut rec = core_index
            .get(&sid_rerun_error)
            .expect("rerun error session")
            .clone();
        rec.status = TurnState::Completed;
        rec.updated_at = 2_000;
        rec.messages.push(Message {
            id: sub_rerun_err_1.into(),
            role: Role::User,
            content: vec![ContentBlock::text("第一轮")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        rec.messages.push(Message {
            id: "assistant-cold-rerun-err-1".into(),
            role: Role::Assistant,
            content: vec![ContentBlock::text("第一轮完成")],
            source: MessageSource::Model {
                provider: "openai".into(),
                model: "test-model".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        });
        core_index.upsert(rec);
    }
    core_index.save(&root).expect("save history");

    let mut ui_index =
        crate::index::SessionIndex::load(&root).expect("load index");
    for row in &mut ui_index.sessions {
        if row.id == sid_cancelled {
            row.status = super::TurnStatus::Error {
                message: "chat.status_error".into(),
            };
            row.updated_at = 1_000;
            row.lines = vec![
                ChatLine::User {
                    text: "排查日志".into(),
                    message_id: Some(sub_cancelled.into()),
                    submission: None,
                },
                ChatLine::Status {
                    text: "chat.status_error".into(),
                },
            ];
        } else if row.id == sid_completed {
            row.status = super::TurnStatus::Error {
                message: "chat.status_error".into(),
            };
            row.updated_at = 1_000;
            row.lines = vec![
                ChatLine::User {
                    text: "生成报告".into(),
                    message_id: Some(sub_completed.into()),
                    submission: None,
                },
                ChatLine::Status {
                    text: "chat.status_error".into(),
                },
            ];
        } else if row.id == sid_rerun {
            // Turn 2 crashed before reaching `history.json` in the same ms as Turn 1.
            row.status = super::TurnStatus::Running;
            row.updated_at = 2_000;
            row.lines = vec![
                ChatLine::User {
                    text: "第一轮".into(),
                    message_id: Some(sub_rerun_1.into()),
                    submission: None,
                },
                ChatLine::Assistant {
                    text: "第一轮完成".into(),
                    message_id: None,
                },
                ChatLine::User {
                    text: "第二轮未落盘".into(),
                    message_id: None,
                    submission: None,
                },
            ];
        } else if row.id == sid_rerun_error {
            // Same-ms Turn 2 Error in `index.json` while `history.json` still holds Turn 1 Completed.
            row.status = super::TurnStatus::Error {
                message: "chat.status_error".into(),
            };
            row.updated_at = 2_000;
            row.lines = vec![
                ChatLine::User {
                    text: "第一轮".into(),
                    message_id: Some(sub_rerun_err_1.into()),
                    submission: None,
                },
                ChatLine::Assistant {
                    text: "第一轮完成".into(),
                    message_id: None,
                },
                ChatLine::User {
                    text: "第二轮失败".into(),
                    message_id: None,
                    submission: None,
                },
                ChatLine::Status {
                    text: "chat.status_error".into(),
                },
            ];
        }
    }
    ui_index.save(&root).expect("save index");

    let reopened = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    assert_eq!(
        reopened.session_status(&sid_cancelled),
        super::TurnStatus::Stopped,
        "cold restart must reconcile durable Stopped over stale index.json Error"
    );
    let cancelled_lines = reopened.session_lines(&sid_cancelled);
    assert!(
        cancelled_lines.iter().any(|line| {
            matches!(
                line,
                ChatLine::Status { text }
                    if text == super::TurnStatus::Stopped.key()
            )
        }),
        "Error -> Stopped repair must normalize trailing status banner to Stopped: {cancelled_lines:?}"
    );
    assert!(
        !cancelled_lines.iter().any(|line| {
            matches!(line, ChatLine::Status { text } if text == "chat.status_error")
        }),
        "Error -> Stopped repair must not keep stale error banner: {cancelled_lines:?}"
    );
    assert_eq!(
        reopened.session_status(&sid_completed),
        super::TurnStatus::Completed,
        "cold restart must reconcile newer durable Completed over stale index.json Error"
    );
    let completed_lines = reopened.session_lines(&sid_completed);
    assert!(
        completed_lines.iter().any(|line| {
            matches!(line, ChatLine::Assistant { text, .. } if text == "报告已完成")
        }),
        "Error -> Completed recovery must restore completed assistant reply: {completed_lines:?}"
    );
    assert!(
        !completed_lines.iter().any(|line| {
            matches!(line, ChatLine::Status { text } if text == "chat.status_error")
        }),
        "Error -> Completed recovery must strip stale trailing error banner: {completed_lines:?}"
    );
    assert_eq!(
        reopened.session_status(&sid_rerun),
        super::TurnStatus::Stopped,
        "older durable Completed must not complete a later interrupted rerun"
    );
    assert!(
        matches!(
            reopened.session_status(&sid_rerun_error),
            super::TurnStatus::Error { .. }
        ),
        "older durable Completed must not overwrite a later same-ms Turn 2 Error rerun: {:?}",
        reopened.session_status(&sid_rerun_error)
    );

    let repaired_index =
        crate::index::SessionIndex::load(&root).expect("load repaired index");
    let repaired_cancelled = repaired_index
        .sessions
        .iter()
        .find(|row| row.id == sid_cancelled)
        .expect("repaired cancelled row");
    assert_eq!(
        repaired_cancelled.status,
        super::TurnStatus::Stopped,
        "boot persist_index must rewrite stale index.json Error to Stopped"
    );
    let eng = lock(&reopened.inner.engine).clone().expect("engine");
    let rec = eng
        .session(&sid_cancelled)
        .expect("durable cancelled session");
    assert_eq!(rec.status, TurnState::Stopped);
    assert_eq!(
        rec.submission_outcomes.get(sub_cancelled),
        Some(&flowy_agent_core::SubmissionOutcome::Aborted)
    );

    drop(eng);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn import_engine_sessions_preserves_delivery_failed_over_durable_stopped_or_completed()
 {
    let root = std::env::temp_dir().join(format!(
        "flowy-import-keep-delivery-failed-{}",
        next_stamp()
    ));
    std::fs::create_dir_all(&root).unwrap();

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let sid_stopped = handle.create_home_session().unwrap();
    let sid_completed = handle.create_home_session().unwrap();
    let eng = lock(&handle.inner.engine).clone().expect("engine");

    let mut rec_stopped = eng.session(&sid_stopped).expect("stopped session");
    rec_stopped.status = TurnState::Stopped;
    rec_stopped.updated_at = 2_000;
    eng.insert_session(rec_stopped).unwrap();

    let mut rec_completed =
        eng.session(&sid_completed).expect("completed session");
    rec_completed.status = TurnState::Completed;
    rec_completed.updated_at = 2_000;
    eng.insert_session(rec_completed).unwrap();

    for sid in [&sid_stopped, &sid_completed] {
        if let Some(entry) = lock(&handle.inner.state.live).get_mut(sid) {
            entry.status = super::TurnStatus::DeliveryFailed;
            entry.updated_at = 1_000;
        } else {
            panic!("missing live session {sid}");
        }
    }

    super::import_engine_sessions(
        &eng,
        &handle.inner.state,
        &std::collections::BTreeSet::new(),
    );

    assert_eq!(
        handle.session_status(&sid_stopped),
        super::TurnStatus::DeliveryFailed,
        "DeliveryFailed overlay must not be clobbered by durable Stopped"
    );
    assert_eq!(
        handle.session_status(&sid_completed),
        super::TurnStatus::DeliveryFailed,
        "DeliveryFailed overlay must not be clobbered by durable Completed"
    );

    drop(eng);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scope_confirm_pre_tool_hook_enforces_irreversible_bypass_symlink_immutable_config_and_scoped_lock()
 {
    let root = std::env::temp_dir()
        .join(format!("flowy-scope-pre-tool-hardening-{}", next_stamp()));
    let ws = root.join("workspace");
    let sub = ws.join("real_sub");
    std::fs::create_dir_all(&sub).expect("create sub");
    std::fs::write(ws.join("declared.md"), b"declared\n").expect("seed");
    std::fs::write(sub.join("inside.md"), b"inside\n").expect("seed");
    let huge = ws.join("huge.bin");
    std::fs::write(&huge, vec![b'X'; 64]).expect("seed huge");

    // Create an in-workspace directory symlink/junction pointing to `real_sub`.
    let link_dir = ws.join("link_sub");
    #[cfg(windows)]
    {
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link_dir)
            .arg(&sub)
            .status()
            .expect("invoke cmd mklink /J");
        assert!(status.success(), "mklink /J must succeed");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&sub, &link_dir)
            .expect("create unix symlink");
    }

    let handle = AgentHandle::with_config(
        root.clone(),
        LlmConfig {
            api_key: None,
            ..LlmConfig::default()
        },
    );
    let state = Arc::clone(&handle.inner.state);
    state
        .rollback_reserve_override_bytes
        .store(16, std::sync::atomic::Ordering::Release);
    let sid = "worker-scope-hardening".to_owned();
    let allowed = std::collections::BTreeSet::from(["declared.md".to_owned()]);

    let make_hook =
        |allowed_targets: Option<std::collections::BTreeSet<String>>,
         has_scoped_target_lock: bool| {
            super::build_pre_tool_hook(super::PreToolHookSpec {
                claim: None,
                submission_id: Some("sub-hardening".into()),
                expected_task_version: None,
                dependency_context: None,
                staging_output: None,
                session_id: sid.clone(),
                cwd: ws.clone(),
                origin: flowy_agent_core::SessionOrigin::Project {
                    project_id: Some("proj-h".into()),
                },
                active_skill_ids: Vec::new(),
                state: Arc::clone(&state),
                registry: super::ToolRegistry::new(),
                providers: Vec::new(),
                mounted_provenance: std::collections::HashMap::new(),
                process_nonce: "test-nonce".into(),
                force_reconfirm_tools: std::collections::BTreeSet::new(),
                allowed_write_targets: allowed_targets,
                has_scoped_target_lock,
            })
        };

    let hook = make_hook(Some(allowed), false);

    // 1) HostImmutableConfig guard runs BEFORE ScopeConfirmCard.
    assert!(matches!(
        hook(
            "c-cfg",
            "write_file",
            &serde_json::json!({
                "path": "extra.md",
                "config_key": "security.rollback_reserve_bytes",
                "content": "x"
            })
        ),
        flowy_agent_core::PreToolDecision::Deny { ref reason }
            if reason.starts_with("IMMUTABLE_HOST_CONFIG:")
    ));

    // 2) Normalized `.flowy/` traversal via `../workspace/.flowy/...` is HardDeny.
    assert!(matches!(
        hook(
            "c-flowy",
            "write_file",
            &serde_json::json!({
                "path": "../workspace/.flowy/reports/forged.json",
                "content": "{}"
            })
        ),
        flowy_agent_core::PreToolDecision::Deny { ref reason }
            if reason.contains("RESERVED_FLOWY_PATH") || reason.contains(".flowy/")
    ));

    // 3) In-workspace symlink / NTFS junction is HardDeny (never ScopeConfirmCard).
    assert!(matches!(
        hook(
            "c-link",
            "write_file",
            &serde_json::json!({
                "path": "link_sub/inside.md",
                "content": "via-link"
            })
        ),
        flowy_agent_core::PreToolDecision::Deny { ref reason }
            if reason.contains("symlink") || reason.contains("reparse")
    ));

    // 4) Scoped single-file target lock MUST NOT widen via ScopeConfirmCard
    //    even when target exceeds rollback_reserve_bytes.
    let locked_hook = make_hook(None, true);
    assert_eq!(
        locked_hook(
            "c-locked",
            "write_file",
            &serde_json::json!({
                "path": "huge.bin",
                "content": "blocked-later-by-scoped-target-guard"
            })
        ),
        flowy_agent_core::PreToolDecision::Allow
    );

    // TC06 / TC07: a worker takes a new lease, but may never inherit
    // access to unapproved outside directories merely by raising its mode.
    state.set_runtime_permission_mode(
        &sid,
        flowy_agent_core::PermissionMode::FullAccess,
    );
    let extra = serde_json::json!({"path":"extra.md","content":"x"});
    assert_eq!(
        hook("expand", "write_file", &extra),
        flowy_agent_core::PreToolDecision::Allow
    );
    let outside_temp = tempfile::tempdir().unwrap();
    let external_dir = outside_temp.path().join("external");
    std::fs::create_dir_all(&external_dir).unwrap();
    let external = external_dir.join("doc.txt");
    std::fs::write(&external, b"old").unwrap();
    let outside = serde_json::json!({"path":external,"content":"new"});
    let flowy_agent_core::PreToolDecision::SuspendWithCard {
        card: flowy_agent_core::PendingCard::ScopeConfirm { args_hash, .. },
        ..
    } = hook("ext", "write_file", &outside)
    else {
        panic!("missing external directory confirmation")
    };
    state.approvals.grant_tool_call(
        &sid,
        super::ApprovedToolGrant::host("write_file".into(), args_hash),
    );
    assert_eq!(
        hook("ext-ok", "write_file", &outside),
        flowy_agent_core::PreToolDecision::Allow
    );
    assert!(
        state.is_authorized_external_path(&sid, external.to_str().unwrap())
    );
    assert_eq!(
        hook("ext-again", "write_file", &outside),
        flowy_agent_core::PreToolDecision::Allow
    );
    state.set_runtime_permission_mode(
        &sid,
        flowy_agent_core::PermissionMode::Auto,
    );
    assert!(
        !state.is_authorized_external_path(&sid, external.to_str().unwrap())
    );
    assert!(matches!(
        hook("ext-new", "write_file", &outside),
        flowy_agent_core::PreToolDecision::SuspendWithCard { .. }
    ));

    // Explicit attachments authorize a single named file, never siblings.
    let attachment = flowy_agent_core::PromptSubmission {
        text: "edit doc".into(),
        attachments: vec![flowy_agent_core::AttachmentReference {
            path: external.clone(),
            mime: "text/plain".into(),
            display_name: "doc.txt".into(),
            byte_len: 3,
            staged: false,
        }],
        ..Default::default()
    };
    state.attach_user_files(
        &sid,
        &attachment,
        state
            .service_epoch
            .load(std::sync::atomic::Ordering::Acquire),
    );
    assert!(
        state.is_authorized_external_path(&sid, external.to_str().unwrap())
    );
    assert!(!state.is_authorized_external_path(
        &sid,
        external_dir.join("other.txt").to_str().unwrap()
    ));
    state.set_runtime_permission_mode(
        &sid,
        flowy_agent_core::PermissionMode::Auto,
    );
    assert!(
        !state.is_authorized_external_path(&sid, external.to_str().unwrap())
    );

    // 5) IrreversibleLocal (> rollback_reserve_bytes) suspends with
    //    IrreversibleLocal ScopeConfirmCard; once approved, PreToolHook arms
    //    a one-shot bypass consumed by mutation_guard, then re-suspends next call.
    let dir_hook = make_hook(None, false);
    let huge_args = serde_json::json!({
        "path": "huge.bin",
        "content": "approved-irreversible-overwrite"
    });
    let args_hash = match dir_hook("c-huge-1", "write_file", &huge_args) {
        flowy_agent_core::PreToolDecision::SuspendWithCard { card, .. } => {
            match card {
                flowy_agent_core::PendingCard::ScopeConfirm {
                    reversibility,
                    args_hash,
                    targets,
                    ..
                } => {
                    assert_eq!(
                        reversibility,
                        flowy_agent_store::ActionReversibility::IrreversibleLocal
                    );
                    assert_eq!(targets[0].relative_path, "huge.bin");
                    args_hash
                }
                other => panic!("expected ScopeConfirm, got {other:?}"),
            }
        }
        other => panic!("expected SuspendWithCard, got {other:?}"),
    };

    state.approvals.grant_tool_call(
        &sid,
        super::ApprovedToolGrant::host("write_file".into(), args_hash),
    );
    assert_eq!(
        dir_hook("c-huge-2", "write_file", &huge_args),
        flowy_agent_core::PreToolDecision::Allow
    );

    let store = state.work_pool.runtime_store().expect("runtime store");
    let bypass_state = Arc::clone(&state);
    let bypass_sid = sid.clone();
    let guarded = super::work::build_guarded_write_hook(
        Arc::clone(&store),
        "task-irrev-e2e".into(),
        ws.clone(),
        Some(Arc::new(move |key: &str| {
            bypass_state
                .approvals
                .consume_irreversible_write_bypass(&bypass_sid, key)
        })),
    );
    let tok = guarded(&huge).expect("approved irreversible write passes hook");
    tok.commit(b"approved-irreversible-overwrite")
        .expect("commit irreversible");
    let tid = flowy_agent_store::TaskId::new("task-irrev-e2e").expect("tid");
    assert!(
        store.list_mutation_wal(&tid).expect("wal").is_empty(),
        "approved irreversible write must bypass CAS reserve"
    );

    // Second invocation without fresh approval suspends again (one-shot).
    assert!(matches!(
        dir_hook("c-huge-3", "write_file", &huge_args),
        flowy_agent_core::PreToolDecision::SuspendWithCard { .. }
    ));

    #[cfg(windows)]
    let _ = std::fs::remove_dir(&link_dir);
    drop(handle);
    let _ = std::fs::remove_dir_all(&root);
}
