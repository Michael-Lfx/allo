//! Kernel regression tests for legacy `SessionOrigin::Unknown` Worker
//! card-resume scope verification and `stop_all_in_conversation` cancellation
//! of `user_input` receipts.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use flowy_agent_core::types::{ContentBlock, Message, MessageSource, Role};
use flowy_agent_core::{
    AcceptanceQueue, DisambiguationOption, DispatchOrigin, ObjectVerifyState,
    PendingCard, ReceiptState, SessionIndex, SessionOrigin, SessionRecord,
    SessionRole, SessionWorkspace, SubmissionAttribution, TrackedObject,
    TrackedObjectKind, TurnScope, TurnState, WorkContract,
};
use flowy_agent_store::{IntakeStatus, ReceiptId, RouterTaskScope, StoreError};

use super::card_resume_scope::{
    DirectWorkerScopeInput, resolve_direct_worker_scope,
};
use crate::config::LlmConfig;
use crate::handle::guards::{normalize_cwd_key, session_working_directory};
use crate::handle::router::space_state::canonical_context_scope_key;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, temp_dir, wait_idle,
};
use crate::handle::work::LEGACY_CARD_RESUME_SCOPE_PREFIX;
use crate::handle::{AgentHandle, CardAction, CardSelection, TaskTarget, lock};
use crate::route_identity::ServiceRouteDescriptor;

fn write_legacy_history(
    root: &Path,
    active: &str,
    sessions: Vec<SessionRecord>,
) {
    let index = SessionIndex {
        active: Some(active.to_owned()),
        sessions,
        ..SessionIndex::default()
    };
    let legacy_path = SessionIndex::legacy_history_path(root);
    std::fs::create_dir_all(legacy_path.parent().expect("sessions dir"))
        .expect("create sessions dir");
    std::fs::write(
        &legacy_path,
        serde_json::to_vec(&index).expect("serialize sessions"),
    )
    .expect("write history.json");
}

fn user_message(id: &str, text: &str) -> Message {
    Message {
        id: id.to_owned(),
        role: Role::User,
        content: vec![ContentBlock::text(text)],
        source: MessageSource::User,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn tool_approval_card(card_id: &str, args_hash: &str) -> PendingCard {
    PendingCard::ToolApproval {
        card_id: card_id.to_owned(),
        created_at_ms: 110,
        tool_name: "custom_ext_write".to_owned(),
        target_summary: "remote endpoint".to_owned(),
        args_hash: args_hash.to_owned(),
        risk_reason: "mutating extension call".to_owned(),
        command_preview: "custom_ext_write()".to_owned(),
    }
}

fn route_descriptor(subject: &str) -> ServiceRouteDescriptor {
    ServiceRouteDescriptor {
        channel: "flowy_cloud".to_owned(),
        issuer: "https://server.flowyaipc.com".to_owned(),
        service: "flowy".to_owned(),
        endpoint: "https://server.flowyaipc.com/v1".to_owned(),
        verified_subject: Some(subject.to_owned()),
        billing_identity: "flowy_cloud_jwt".to_owned(),
        credential_ref_version: None,
    }
}

#[test]
fn legacy_unknown_worker_disambiguation_resume_succeeds_and_keeps_sibling_card()
{
    let root = temp_dir("legacy-unknown-disambig-resume");
    let router = SessionRecord {
        id: "r-ux".to_owned(),
        title: "Legacy Router".to_owned(),
        titled: true,
        updated_at: 300,
        role: SessionRole::Router,
        card_origins: BTreeMap::from([
            ("card-first".to_owned(), "u-a".to_owned()),
            ("card-second".to_owned(), "u-b".to_owned()),
        ]),
        messages: vec![
            user_message("u-a", "检查脚本"),
            user_message("u-b", "导出第二份季度文件"),
        ],
        ..SessionRecord::default()
    };
    let worker_first = SessionRecord {
        id: "w-c1".to_owned(),
        title: "请求A".to_owned(),
        titled: true,
        updated_at: 310,
        role: SessionRole::Worker,
        root_session_id: Some("r-ux".to_owned()),
        status: TurnState::WaitingForUser,
        card_origins: BTreeMap::from([(
            "card-first".to_owned(),
            "u-a".to_owned(),
        )]),
        pending_cards: vec![tool_approval_card("card-first", "hash-first")],
        messages: vec![user_message("sub-c1", "检查脚本")],
        ..SessionRecord::default()
    };
    let worker_second = SessionRecord {
        id: "w-c2".to_owned(),
        title: "请求B".to_owned(),
        titled: true,
        updated_at: 320,
        role: SessionRole::Worker,
        root_session_id: Some("r-ux".to_owned()),
        status: TurnState::WaitingForUser,
        card_origins: BTreeMap::from([(
            "card-second".to_owned(),
            "u-b".to_owned(),
        )]),
        work_contract: Some(WorkContract {
            revision: 1,
            objects: vec![
                TrackedObject {
                    object_id: "opt-q1".to_owned(),
                    kind: TrackedObjectKind::Deliverable,
                    filename: Some("report-v1.md".to_owned()),
                    extension: "md".to_owned(),
                    anchor_summary: "reports/report-v1.md".to_owned(),
                    overrides: BTreeMap::new(),
                    verify_state: ObjectVerifyState::default(),
                },
                TrackedObject {
                    object_id: "opt-q2".to_owned(),
                    kind: TrackedObjectKind::Deliverable,
                    filename: Some("report-v2.md".to_owned()),
                    extension: "md".to_owned(),
                    anchor_summary: "reports/report-v2.md".to_owned(),
                    overrides: BTreeMap::new(),
                    verify_state: ObjectVerifyState::default(),
                },
            ],
            ..WorkContract::default()
        }),
        pending_cards: vec![PendingCard::Disambiguation {
            card_id: "card-second".to_owned(),
            created_at_ms: 200,
            prompt: "请选择目标简报版本".to_owned(),
            impact_boundary: "仅写入所选文件".to_owned(),
            options: vec![
                DisambiguationOption {
                    object_id: "opt-q1".to_owned(),
                    label: "report-v1.md".to_owned(),
                    anchor_summary: "reports/report-v1.md".to_owned(),
                    extension: "md".to_owned(),
                },
                DisambiguationOption {
                    object_id: "opt-q2".to_owned(),
                    label: "report-v2.md".to_owned(),
                    anchor_summary: "reports/report-v2.md".to_owned(),
                    extension: "md".to_owned(),
                },
            ],
            allow_multi: false,
            dispatch_receipt_id: None,
            submission: None,
        }],
        messages: vec![user_message("sub-c2", "导出季度文件")],
        ..SessionRecord::default()
    };
    write_legacy_history(
        &root,
        "r-ux",
        vec![router, worker_first, worker_second],
    );

    let seen_prompts = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_prompts_c = Arc::clone(&seen_prompts);
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            seen_prompts_c.lock().unwrap().push(req.last_user.clone());
            MockReply::Text("已按确认目标继续。".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: "w-c2".to_owned(),
            card_id: "card-second".to_owned(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-q1".to_owned()],
            },
        })
        .expect("legacy Unknown Worker disambiguation resume should succeed");
    wait_idle(&handle, "w-c2", "disambiguation resume settled");

    let remaining = handle.root_pending_cards("r-ux");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].card.card_id(), "card-first");
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: "w-c2".to_owned(),
            card_id: "card-second".to_owned(),
            selection: CardSelection::Disambiguate {
                object_ids: vec!["opt-q2".to_owned()],
            },
        }),
        Err("notice.card_not_found")
    );

    let updated = lock(&handle.inner.engine)
        .clone()
        .expect("engine")
        .session("w-c2")
        .expect("w-c2");
    assert_eq!(
        updated.work_contract.as_ref().map(|c| c.revision),
        Some(2),
        "disambiguation resume must advance contract revision from 1 to 2"
    );
    assert!(updated.consumed_card_resolutions.contains("card-second"));
    assert!(
        !seen_prompts.lock().unwrap().is_empty(),
        "worker disambiguation resume must invoke model turn"
    );
}

#[test]
fn legacy_unknown_worker_is_not_globally_exempt_without_staged_card_resume() {
    let root = temp_dir("legacy-unknown-no-global-exempt");
    let router = SessionRecord {
        id: "r-unk".to_owned(),
        title: "Unknown Router".to_owned(),
        titled: true,
        updated_at: 100,
        role: SessionRole::Router,
        messages: vec![user_message("u-unk", "prior legacy request")],
        ..SessionRecord::default()
    };
    let worker = SessionRecord {
        id: "w-unk".to_owned(),
        title: "Unknown Worker".to_owned(),
        titled: true,
        updated_at: 110,
        role: SessionRole::Worker,
        root_session_id: Some("r-unk".to_owned()),
        active_task_version: Some(1),
        messages: vec![user_message("sub-unk-0", "prior legacy task")],
        ..SessionRecord::default()
    };
    write_legacy_history(&root, "r-unk", vec![router, worker]);

    assert_eq!(
        canonical_context_scope_key(&SessionOrigin::Unknown, None),
        None
    );

    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    let engine = lock(&handle.inner.engine).clone().expect("engine");
    let worker_rec = engine.session("w-unk").expect("worker record");
    let queue = AcceptanceQueue::new(root.to_path_buf());
    let receipt = queue
        .accept_strict_with_origin(
            "w-unk",
            "ordinary non-card work",
            Some("req-unk"),
            DispatchOrigin {
                router_session_id: Some("r-unk".to_owned()),
                dispatch_identity: Some("req:req-unk".to_owned()),
                expected_task_version: Some(1),
                ..DispatchOrigin::default()
            },
            1_760_000_000_100,
        )
        .expect("accept strict receipt");

    assert!(matches!(
        handle
            .inner
            .state
            .work_pool
            .enqueue_worker(&receipt, &worker_rec),
        Err(StoreError::RouterTaskConflict)
    ));
    assert!(matches!(
        handle.inner.state.work_pool.accept_worker_payload(
            "direct-unk-1",
            &worker_rec,
            1,
            "{}".to_owned(),
        ),
        Err(StoreError::RouterTaskConflict)
    ));
    let forged_scope = RouterTaskScope {
        root_session_id: "r-unk".to_owned(),
        scope_key: format!("{LEGACY_CARD_RESUME_SCOPE_PREFIX}forged"),
    };
    assert!(matches!(
        handle
            .inner
            .state
            .work_pool
            .accept_verified_direct_worker_payload(
                "direct-unk-2",
                &worker_rec,
                &forged_scope,
                1,
                "{}".to_owned(),
            ),
        Err(StoreError::RouterTaskConflict)
    ));
    assert_eq!(
        handle
            .inner
            .claim_worker_slot(&receipt, "w-unk", "sub-unk")
            .err(),
        Some("notice.target_changed_reselect")
    );

    let cwd = session_working_directory(&root, None);
    let cwd_key = normalize_cwd_key(&cwd);
    assert_eq!(
        resolve_direct_worker_scope(
            &handle.inner,
            DirectWorkerScopeInput {
                engine: &engine,
                worker: &worker_rec,
                cwd: &cwd,
                cwd_key: &cwd_key,
                prompt_source: &MessageSource::User,
                turn_dispatch_receipt_id: None,
                turn_attribution: &SubmissionAttribution {
                    router_session_id: Some("r-unk".to_owned()),
                    ..SubmissionAttribution::default()
                },
                pre_resolved_contract: None,
            },
        ),
        Err("notice.target_changed_reselect")
    );
}

#[test]
fn legacy_unknown_card_resume_rejects_cross_account_directory_scope_and_version()
 {
    let root = temp_dir("legacy-unknown-adversarial-rejects");
    let dir_a = root.join("proj-a");
    let dir_b = root.join("proj-b");
    std::fs::create_dir_all(&dir_a).expect("dir_a");
    std::fs::create_dir_all(&dir_b).expect("dir_b");

    let route_a = route_descriptor("uid:account-a");
    let route_b = route_descriptor("uid:account-b");
    let key_a = route_a.canonical_route_key().expect("key_a");
    let key_b = route_b.canonical_route_key().expect("key_b");

    let sessions = vec![
        // (a) Cross-account: Router belongs to account A, Worker belongs to account B.
        SessionRecord {
            id: "r-acct".to_owned(),
            title: "Acct Router".to_owned(),
            titled: true,
            updated_at: 100,
            role: SessionRole::Router,
            last_route_key: Some(key_a.clone()),
            messages: vec![user_message("u-acct", "run")],
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "w-acct".to_owned(),
            title: "Acct Worker".to_owned(),
            titled: true,
            updated_at: 101,
            role: SessionRole::Worker,
            root_session_id: Some("r-acct".to_owned()),
            status: TurnState::WaitingForUser,
            last_route_key: Some(key_b),
            pending_cards: vec![tool_approval_card("card-acct", "hash-acct")],
            messages: vec![user_message("u-w-acct", "run")],
            ..SessionRecord::default()
        },
        // (b) Cross-directory: Project Router bound to dir_a, Unknown Worker bound to dir_b.
        SessionRecord {
            id: "r-dir".to_owned(),
            title: "Dir Router".to_owned(),
            titled: true,
            updated_at: 110,
            role: SessionRole::Router,
            origin: SessionOrigin::Project {
                project_id: Some("proj-a".to_owned()),
            },
            workspace: Some(SessionWorkspace {
                root: dir_a.clone(),
            }),
            last_route_key: Some(key_a.clone()),
            messages: vec![user_message("u-dir", "run")],
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "w-dir".to_owned(),
            title: "Dir Worker".to_owned(),
            titled: true,
            updated_at: 111,
            role: SessionRole::Worker,
            root_session_id: Some("r-dir".to_owned()),
            workspace: Some(SessionWorkspace {
                root: dir_b.clone(),
            }),
            status: TurnState::WaitingForUser,
            last_route_key: Some(key_a.clone()),
            pending_cards: vec![tool_approval_card("card-dir", "hash-dir")],
            messages: vec![user_message("u-w-dir", "run")],
            ..SessionRecord::default()
        },
        // (c) Cross-scope: origin submission_scopes records Project(proj-a, dir_a),
        //     while Worker points to dir_b.
        SessionRecord {
            id: "r-scope".to_owned(),
            title: "Scope Router".to_owned(),
            titled: true,
            updated_at: 120,
            role: SessionRole::Router,
            last_route_key: Some(key_a.clone()),
            card_origins: BTreeMap::from([(
                "card-scope".to_owned(),
                "u-scope".to_owned(),
            )]),
            submission_scopes: BTreeMap::from([(
                "u-scope".to_owned(),
                TurnScope::project(Some("proj-a".to_owned()), dir_a),
            )]),
            messages: vec![user_message("u-scope", "run")],
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "w-scope".to_owned(),
            title: "Scope Worker".to_owned(),
            titled: true,
            updated_at: 121,
            role: SessionRole::Worker,
            root_session_id: Some("r-scope".to_owned()),
            workspace: Some(SessionWorkspace { root: dir_b }),
            status: TurnState::WaitingForUser,
            last_route_key: Some(key_a.clone()),
            card_origins: BTreeMap::from([(
                "card-scope".to_owned(),
                "u-scope".to_owned(),
            )]),
            pending_cards: vec![tool_approval_card("card-scope", "hash-scope")],
            messages: vec![user_message("u-w-scope", "run")],
            ..SessionRecord::default()
        },
        // (d) Version mismatch: active_task_version (3) exceeds work_contract.revision (1).
        SessionRecord {
            id: "r-ver".to_owned(),
            title: "Ver Router".to_owned(),
            titled: true,
            updated_at: 130,
            role: SessionRole::Router,
            last_route_key: Some(key_a.clone()),
            messages: vec![user_message("u-ver", "run")],
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "w-ver".to_owned(),
            title: "Ver Worker".to_owned(),
            titled: true,
            updated_at: 131,
            role: SessionRole::Worker,
            root_session_id: Some("r-ver".to_owned()),
            status: TurnState::WaitingForUser,
            last_route_key: Some(key_a),
            active_task_version: Some(3),
            work_contract: Some(WorkContract {
                revision: 1,
                ..WorkContract::default()
            }),
            pending_cards: vec![tool_approval_card("card-ver", "hash-ver")],
            messages: vec![user_message("u-w-ver", "run")],
            ..SessionRecord::default()
        },
    ];
    write_legacy_history(&root, "r-acct", sessions);

    let llm_calls = Arc::new(Mutex::new(0_usize));
    let llm_calls_c = Arc::clone(&llm_calls);
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |_, _| {
            *llm_calls_c.lock().unwrap() += 1;
            MockReply::Text("should never run".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    assert!(handle.set_service_route(Some(route_a)).is_some());

    // (a) Cross-account rejected and card preserved.
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: "w-acct".to_owned(),
            card_id: "card-acct".to_owned(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-acct".to_owned(),
            },
        }),
        Err("notice.route_confirmation_required")
    );
    assert_eq!(handle.root_pending_cards("r-acct").len(), 1);

    // (b) Cross-directory rejected and card preserved.
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: "w-dir".to_owned(),
            card_id: "card-dir".to_owned(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-dir".to_owned(),
            },
        }),
        Err("notice.target_changed_reselect")
    );
    assert_eq!(handle.root_pending_cards("r-dir").len(), 1);

    // (c) Cross-scope rejected and card preserved.
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: "w-scope".to_owned(),
            card_id: "card-scope".to_owned(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-scope".to_owned(),
            },
        }),
        Err("notice.target_changed_reselect")
    );
    assert_eq!(handle.root_pending_cards("r-scope").len(), 1);

    // (d) Version mismatch rejected and card preserved.
    assert_eq!(
        handle.apply_card_action(CardAction::ResolveCard {
            session_id: "w-ver".to_owned(),
            card_id: "card-ver".to_owned(),
            selection: CardSelection::ApproveTool {
                args_hash: "hash-ver".to_owned(),
            },
        }),
        Err("notice.target_changed_reselect")
    );
    assert_eq!(handle.root_pending_cards("r-ver").len(), 1);

    assert_eq!(
        *llm_calls.lock().unwrap(),
        0,
        "rejected legacy card resumes must never invoke outbound LLM turns"
    );
}

#[test]
fn stop_all_in_conversation_cancels_legacy_standard_and_mixed_router_user_input()
 {
    let root = temp_dir("stop-all-user-input-receipts");
    let ws_dir = root.join("legacy-ws");
    std::fs::create_dir_all(&ws_dir).expect("legacy ws");

    let sessions = vec![
        SessionRecord {
            id: "legacy-std".to_owned(),
            title: "Legacy Standard".to_owned(),
            titled: true,
            updated_at: 100,
            role: SessionRole::Standard,
            origin: SessionOrigin::Project {
                project_id: Some("proj-old".to_owned()),
            },
            workspace: Some(SessionWorkspace { root: ws_dir }),
            messages: vec![user_message("u-std", "old question")],
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "r-mix".to_owned(),
            title: "Mixed Router".to_owned(),
            titled: true,
            updated_at: 200,
            role: SessionRole::Router,
            origin: SessionOrigin::Home,
            ..SessionRecord::default()
        },
        SessionRecord {
            id: "w-mix".to_owned(),
            title: "Mixed Worker".to_owned(),
            titled: true,
            updated_at: 210,
            role: SessionRole::Worker,
            origin: SessionOrigin::Home,
            root_session_id: Some("r-mix".to_owned()),
            active_task_version: Some(1),
            ..SessionRecord::default()
        },
    ];
    write_legacy_history(&root, "legacy-std", sessions);

    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    let queue = AcceptanceQueue::new(root.to_path_buf());

    // (a) Legacy Standard session with a queued `user_input` receipt.
    let std_rcpt = queue
        .accept(
            Some("legacy-std"),
            "in-flight legacy queued work",
            1_760_000_000_700,
        )
        .expect("accept legacy standard receipt");
    assert!(
        handle
            .session_stop_targets("legacy-std")
            .iter()
            .any(|target| matches!(&target.target, TaskTarget::Receipt(id) if id == &std_rcpt.id))
    );
    assert_eq!(handle.stop_all_in_conversation("legacy-std"), Ok(1));
    assert_eq!(
        handle.receipt_state(&std_rcpt.id),
        Some(ReceiptState::Cancelled)
    );

    let store = handle
        .inner
        .state
        .work_pool
        .existing_runtime_store()
        .expect("runtime store lookup")
        .expect("runtime store initialized");
    let std_intake = store
        .get_intake(&ReceiptId::new(&std_rcpt.id).expect("receipt id"))
        .expect("get std intake")
        .expect("std intake present");
    assert_eq!(std_intake.status, IntakeStatus::Cancelled);
    assert_eq!(
        store
            .get_session_control_state("legacy-std", "user_input")
            .expect("std control state")
            .stop_epoch,
        0,
        "stop_all_in_conversation must not persist stop_scope for user_input"
    );

    // (b) Home Router with BOTH a queued Work receipt and a queued user_input receipt.
    let worker_rec = lock(&handle.inner.engine)
        .clone()
        .expect("engine")
        .session("w-mix")
        .expect("w-mix");
    let work_rcpt = queue
        .accept_strict_with_origin(
            "w-mix",
            "background work",
            Some("req-mix"),
            DispatchOrigin {
                router_session_id: Some("r-mix".to_owned()),
                dispatch_identity: Some("req:req-mix".to_owned()),
                expected_task_version: Some(1),
                ..DispatchOrigin::default()
            },
            1_760_000_000_800,
        )
        .expect("accept work receipt");
    handle
        .inner
        .state
        .work_pool
        .enqueue_worker(&work_rcpt, &worker_rec)
        .expect("enqueue work");
    let deferred_rcpt = queue
        .accept(
            Some("r-mix"),
            "deferred router user input",
            1_760_000_000_810,
        )
        .expect("accept deferred router receipt");

    let cancelled_count = handle
        .stop_all_in_conversation("r-mix")
        .expect("stop_all_in_conversation on mixed router must succeed");
    assert!(cancelled_count >= 2);
    assert_eq!(
        handle.receipt_state(&work_rcpt.id),
        Some(ReceiptState::Cancelled)
    );
    assert_eq!(
        handle.receipt_state(&deferred_rcpt.id),
        Some(ReceiptState::Cancelled)
    );
    assert!(
        store
            .get_session_control_state("r-mix", "home")
            .expect("home control state")
            .stop_epoch
            >= 1,
        "Work scope must still bump stop_epoch"
    );
    assert_eq!(
        store
            .get_session_control_state("r-mix", "user_input")
            .expect("user_input control state")
            .stop_epoch,
        0,
        "user_input scope must not be touched by persist_stop_scope"
    );
}
