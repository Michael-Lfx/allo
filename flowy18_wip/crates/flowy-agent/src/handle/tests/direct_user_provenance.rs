use std::time::{Duration, Instant};

use flowy_agent_core::{
    PromptSubmission, SessionOrigin, SessionRole, WorkAccessMode,
};
use flowy_memory::{CreateSubjectInput, MemoryService, SubjectKind};

use super::*;
use crate::handle::direct_user_provenance::sha256_bytes;
use crate::route_identity::{CredentialRefVersion, ServiceRouteDescriptor};

fn prov_test_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "flowy-agent-prov-{tag}-{}-{}",
        std::process::id(),
        next_stamp()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create provenance test dir");
    dir
}

fn wait_idle(handle: &AgentHandle, session_id: &str) {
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
fn tc08_restart_restores_only_the_chosen_session_mode() {
    use flowy_agent_core::PermissionMode::{Auto, FullAccess};
    let dir = tempfile::tempdir().unwrap();
    let handle =
        AgentHandle::with_config(dir.path().to_owned(), LlmConfig::default());
    let id = handle.create_router_session().unwrap();
    let other = handle.create_router_session().unwrap();
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(handle.session_permission_view(&id), (Auto, Auto));
    handle.set_session_permission_mode(&id, FullAccess).unwrap();
    handle
        .inner
        .state
        .authorize_external_root(&id, folder.path())
        .unwrap();
    assert_eq!(
        handle.session_permission_view(&id),
        (FullAccess, FullAccess)
    );
    drop(handle);
    let reopened =
        AgentHandle::with_config(dir.path().to_owned(), LlmConfig::default());
    assert_eq!(
        reopened.session_permission_view(&id),
        (FullAccess, FullAccess)
    );
    assert_eq!(reopened.session_permission_view(&other), (Auto, Auto));
    assert!(
        !reopened
            .inner
            .state
            .is_authorized_external_path(&id, &folder.path().to_string_lossy())
    );
    reopened.set_session_permission_mode(&id, Auto).unwrap();
    drop(reopened);
    let reopened =
        AgentHandle::with_config(dir.path().to_owned(), LlmConfig::default());
    assert_eq!(reopened.session_permission_view(&id), (Auto, Auto));
}

#[test]
fn dm22_direct_user_provenance_distinguishes_same_text_worker_and_invalidates_on_switch()
 {
    let root = prov_test_dir("dm22-prov");
    let memory = MemoryService::open(MemoryService::default_db_path(&root))
        .expect("open memory service");
    let handle = AgentHandle::with_config(root.clone(), LlmConfig::default());
    let rt = handle.runtime_handle();

    let matter_a = rt
        .block_on(memory.create_subject(CreateSubjectInput {
            kind: SubjectKind::Matter,
            name: "青禾一期".into(),
            contact_org: None,
        }))
        .expect("create matter A");

    let router_id = handle.create_router_session().expect("create router");
    rt.block_on(handle.bind_session_matter(
        &memory,
        &router_id,
        Some(matter_a.id.clone()),
    ))
    .expect("bind matter");
    let gen0 = handle.context_generation();

    // 1. Direct plain-text submission with double spaces, newline, emoji, and negation succeeds & verifies.
    let raw_quote = "总价 32万  只供试算，\n不要报价 🚫";
    let digest = sha256_bytes(raw_quote.as_bytes());
    let sub_direct: u128 = 0x1111_0001;
    let prompt = PromptSubmission {
        text: raw_quote.to_owned(),
        display_text: None,
        skills: Vec::new(),
        references: Vec::new(),
        attachments: Vec::new(),
        quote: None,
    };
    let sid = handle
        .submit_router_direct_submission_if_active(
            sub_direct,
            prompt,
            Some(digest),
            Some(&router_id),
            gen0,
            None,
        )
        .expect("submit direct");
    assert_eq!(sid, router_id);
    wait_idle(&handle, &router_id);

    let msg_id_direct = format!("submission-{sub_direct:032x}");
    let verified = handle
        .verify_direct_user_message(&router_id, &msg_id_direct)
        .expect("direct plain-text message must verify");
    assert_eq!(verified.raw_text, raw_quote);
    assert_eq!(verified.sha256, digest);
    assert_eq!(
        verified.bound_matter_id.as_deref(),
        Some(matter_a.id.as_str())
    );

    // 2. Identical text "继续" from direct user vs unattested internal submit_router_message:
    // ONLY the direct-attested message ID verifies.
    let sub_user_cont: u128 = 0x1111_0002;
    let cont_digest = sha256_bytes("继续".as_bytes());
    handle
        .submit_router_direct_submission_if_active(
            sub_user_cont,
            PromptSubmission {
                text: "继续".to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(cont_digest),
            Some(&router_id),
            handle.context_generation(),
            None,
        )
        .expect("submit user continue");
    wait_idle(&handle, &router_id);

    let sub_internal_cont: u128 = 0x1111_0003;
    handle
        .submit_router_message(&router_id, sub_internal_cont, "继续")
        .expect("submit internal continue");
    wait_idle(&handle, &router_id);

    assert!(
        handle
            .verify_direct_user_message(
                &router_id,
                &format!("submission-{sub_user_cont:032x}")
            )
            .is_some()
    );
    assert_eq!(
        handle.verify_direct_user_message(
            &router_id,
            &format!("submission-{sub_internal_cont:032x}")
        ),
        None,
        "unattested message with identical text '继续' must NOT verify"
    );

    // 3. Digest mismatch (e.g. collapsed whitespace or leading/trailing trim) is never attested.
    let sub_trimmed: u128 = 0x1111_0004;
    let padded_raw = "  前后空格  ";
    handle
        .submit_router_direct_submission_if_active(
            sub_trimmed,
            PromptSubmission {
                text: padded_raw.to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(sha256_bytes(padded_raw.as_bytes())),
            Some(&router_id),
            handle.context_generation(),
            None,
        )
        .expect("submit padded");
    wait_idle(&handle, &router_id);
    assert_eq!(
        handle.verify_direct_user_message(
            &router_id,
            &format!("submission-{sub_trimmed:032x}")
        ),
        None,
        "trimmed message whose persisted bytes differ from raw input must NOT verify"
    );

    // 4. Explicit display_text (rewritten/structured) is rejected even if a digest was supplied.
    let sub_display: u128 = 0x1111_0005;
    handle
        .submit_router_direct_submission_if_active(
            sub_display,
            PromptSubmission {
                text: "结构化正文".to_owned(),
                display_text: Some("展示文本".to_owned()),
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(sha256_bytes("结构化正文".as_bytes())),
            Some(&router_id),
            handle.context_generation(),
            None,
        )
        .expect("submit display");
    wait_idle(&handle, &router_id);
    assert_eq!(
        handle.verify_direct_user_message(
            &router_id,
            &format!("submission-{sub_display:032x}")
        ),
        None
    );

    // 4b. H1 windowed history off-page & same-text different-ID separation.
    let win_latest = handle.chat_history_window(&ChatHistoryWindowRequest {
        session_id: router_id.clone(),
        view_instance: 1,
        request_seq: 1,
        direction: ChatHistoryDirection::Latest,
        max_turns: 1,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    });
    assert!(win_latest.total_turns >= 5, "{win_latest:?}");
    assert!(win_latest.has_older, "earliest turn must be off-page");
    let has_mid = |rows: &[ChatLine], target: &str| {
        rows.iter().any(|row| {
            matches!(row, ChatLine::User { message_id: Some(id), .. } if id == target)
        })
    };
    assert!(
        !has_mid(&win_latest.history.rows, &msg_id_direct),
        "msg_id_direct must lie outside Latest(1) window"
    );
    assert!(
        handle
            .verify_direct_user_message(&router_id, &msg_id_direct)
            .is_some(),
        "off-page direct user message must remain verifiable by ID"
    );
    let user_cont_id = format!("submission-{sub_user_cont:032x}");
    let internal_cont_id = format!("submission-{sub_internal_cont:032x}");
    let win_around = handle.chat_history_window(&ChatHistoryWindowRequest {
        session_id: router_id.clone(),
        view_instance: 1,
        request_seq: 2,
        direction: ChatHistoryDirection::Around(ChatHistoryAnchor::Message {
            kind: Some(ChatHistoryRowKind::User),
            id: user_cont_id.clone(),
        }),
        max_turns: 1,
        max_bytes: DEFAULT_HISTORY_WINDOW_MAX_BYTES,
        known_revision: None,
        known_summary_revision: None,
    });
    assert_eq!(win_around.outcome, ChatHistoryWindowOutcome::Loaded);
    assert!(has_mid(&win_around.history.rows, &user_cont_id));
    assert!(!has_mid(&win_around.history.rows, &internal_cont_id));
    assert!(
        handle
            .verify_direct_user_message(&router_id, &user_cont_id)
            .is_some()
    );
    assert_eq!(
        handle.verify_direct_user_message(&router_id, &internal_cont_id),
        None
    );

    // 5. Worker session is never eligible even with identical text/message ID.
    let mut no_ws = None;
    let worker_id = handle
        .inner
        .create_session_with_role_inner(
            SessionOrigin::Home,
            &mut no_ws,
            false,
            SessionRole::Worker,
            Some(router_id.clone()),
            WorkAccessMode::ReadOnly,
        )
        .expect("create worker");
    assert_eq!(
        handle.verify_direct_user_message(&worker_id, &msg_id_direct),
        None
    );

    // 6. Switching service route clears all in-memory attestations and bumps service_epoch.
    let route_a = ServiceRouteDescriptor {
        channel: "byok".to_owned(),
        issuer: "local-test".to_owned(),
        service: "openai".to_owned(),
        endpoint: "http://127.0.0.1:1/v1".to_owned(),
        verified_subject: Some("uid:test-a".to_owned()),
        billing_identity: "byok".to_owned(),
        credential_ref_version: CredentialRefVersion::from_secret("key-a"),
    };
    let route_b = ServiceRouteDescriptor {
        channel: "byok".to_owned(),
        issuer: "local-test".to_owned(),
        service: "openai".to_owned(),
        endpoint: "http://127.0.0.1:2/v1".to_owned(),
        verified_subject: Some("uid:test-b".to_owned()),
        billing_identity: "byok".to_owned(),
        credential_ref_version: CredentialRefVersion::from_secret("key-b"),
    };
    handle
        .apply_config_with_route(LlmConfig::default(), Some(route_a))
        .expect("apply route A");
    handle
        .apply_config_with_route(LlmConfig::default(), Some(route_b))
        .expect("apply route B");
    assert_eq!(
        handle.verify_direct_user_message(&router_id, &msg_id_direct),
        None,
        "route switch must invalidate prior in-memory attestation"
    );

    // 7. Cold restart (fresh AgentHandle on same root) does not resurrect attestation.
    drop(handle);
    let restarted =
        AgentHandle::with_config(root.clone(), LlmConfig::default());
    assert_eq!(
        restarted.verify_direct_user_message(&router_id, &msg_id_direct),
        None,
        "attestation is in-memory only and must not survive restart"
    );

    // 8. Live delete_session clears in-memory direct_user_provenance immediately.
    let del_router = restarted.create_router_session().expect("del router");
    let del_gen = restarted.context_generation();
    let del_text = "待删除会话的原话";
    let del_digest = sha256_bytes(del_text.as_bytes());
    let del_sub: u128 = 0x1111_0099;
    restarted
        .submit_router_direct_submission_if_active(
            del_sub,
            PromptSubmission {
                text: del_text.to_owned(),
                display_text: None,
                skills: Vec::new(),
                references: Vec::new(),
                attachments: Vec::new(),
                quote: None,
            },
            Some(del_digest),
            Some(&del_router),
            del_gen,
            None,
        )
        .expect("submit del router");
    wait_idle(&restarted, &del_router);
    let del_msg_id = format!("submission-{del_sub:032x}");
    assert!(
        restarted
            .verify_direct_user_message(&del_router, &del_msg_id)
            .is_some()
    );
    restarted
        .delete_session(&del_router)
        .expect("delete session");
    assert_eq!(
        restarted.verify_direct_user_message(&del_router, &del_msg_id),
        None
    );
    assert!(
        lock(&restarted.inner.state.direct_user_provenance)
            .is_empty_for_session_test(&del_router),
        "delete_session must remove provenance ledger entries for deleted session"
    );
    drop(restarted);
    let _ = std::fs::remove_dir_all(&root);
}
