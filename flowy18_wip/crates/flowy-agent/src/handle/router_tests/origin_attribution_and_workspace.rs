use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir,
    wait_idle, wait_until,
};
use flowy_agent_core::{
    MessageSource, PendingCard, SessionRole, WorkAccessMode,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use super::super::*;

#[test]
fn pr3_case_a_unattributed_none_origin_never_tags_legacy_or_pollutes_turn2_across_restart()
 {
    let root = temp_dir("pr3-case-a-none-origin");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-case-a";
    let worker_ok = "w-pr3-none-ok";
    let worker_err = "w-pr3-none-err";
    let q1_id = "submission-00000000000000000000000000000a01";
    let q2_id = "submission-00000000000000000000000000000a02";
    let w_ok_sub = "submission-00000000000000000000000000000a11";
    let w_err_sub = "submission-00000000000000000000000000000a12";

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "PR3 Case A".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：查上海天气",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-a-q1-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已开始查询上海天气。",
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
                id: "msg-a-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "17 乘以 23 等于 391。",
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

    let worker_ok_rec = flowy_agent_core::SessionRecord {
        id: worker_ok.into(),
        title: "上海天气查询".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        messages: vec![
            flowy_agent_core::Message {
                id: w_ok_sub.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "查上海天气",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-w-ok-ans".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "上海今日晴 29℃（未归因结论-不应污染问题二）",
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

    let worker_err_rec = flowy_agent_core::SessionRecord {
        id: worker_err.into(),
        title: "上海天气失败任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Error {
            message: "worker failed".into(),
        },
        active_task_version: Some(1),
        messages: vec![flowy_agent_core::Message {
            id: w_err_sub.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("查上海风速")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_ok_rec, worker_err_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");

    // Commit both a successful and a failed post-S2 Worker result whose
    // `origin_message_id` cannot be resolved (`None`).
    let ok_outcome = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_ok,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(w_ok_sub),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .expect("unattributed success must still persist");
    assert!(!ok_outcome.record.legacy_fallback);
    assert_eq!(ok_outcome.record.origin_message_id, None);
    assert!(!ok_outcome.record.delivered_to_chat);
    assert!(ok_outcome.record.body.contains("上海今日晴 29℃"));

    let err_outcome = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_err,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(w_err_sub),
            is_error: true,
            error_body: Some("chat.status_error"),
        },
    )
    .unwrap()
    .expect("unattributed error must still persist");
    assert!(!err_outcome.record.legacy_fallback);
    assert_eq!(err_outcome.record.origin_message_id, None);
    assert!(!err_outcome.record.delivered_to_chat);
    assert!(err_outcome.record.is_error);

    // Summary/announcement gates must refuse unattributed non-legacy commits.
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_ok,
        None,
        super::work_events::WorkEventKind::Completed,
        Some(&ok_outcome.record),
    ));
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_err,
        None,
        super::work_events::WorkEventKind::Failed,
        Some(&err_outcome.record),
    ));
    let batch_events = vec![
        super::work_events::WorkEvent {
            worker_id: worker_ok.into(),
            submission_id: Some(w_ok_sub.into()),
            contract_revision: Some(0),
            origin_message_id: None,
            result_key: Some(ok_outcome.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now,
        },
        super::work_events::WorkEvent {
            worker_id: worker_err.into(),
            submission_id: Some(w_err_sub.into()),
            contract_revision: Some(0),
            origin_message_id: None,
            result_key: Some(err_outcome.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        },
    ];
    let router_snap = engine.session(router_id).unwrap();
    assert!(!super::work_events::batch_needs_stage_synthesis(
        &handle.child_works(router_id),
        Some(&router_snap),
        &batch_events,
    ));

    let assert_turn2_clean = |h: &AgentHandle, stage: &str| {
        let hist = h.chat_history();
        let q2_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("17 乘以 23")))
            .expect("Q2 user row");
        let turn2_rows = &hist.rows[q2_pos + 1..];
        assert!(
            turn2_rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("391")
            )),
            "{stage}: Turn 2 must keep its own reply: {turn2_rows:?}"
        );
        let turn2_public: Vec<&ChatLine> = turn2_rows
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q2_pos + 1 + rel).copied()
                    == Some(crate::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn2_public.len(),
            1,
            "{stage}: Turn 2 must have strictly 1 PublicReply: {turn2_public:?}"
        );
        assert!(
            matches!(turn2_public[0], ChatLine::Assistant { text, .. } if text.contains("391")),
            "{stage}: Turn 2 PublicReply must be its own reply: {turn2_public:?}"
        );
        assert!(
            !hist.rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("上海今日晴 29℃")
                        || text.contains("恶意未归因总结")
            )),
            "{stage}: unattributed non-legacy body/summary must never project into chat: {:?}",
            hist.rows
        );
        assert!(
            !turn2_rows
                .iter()
                .any(|l| matches!(l, ChatLine::Status { .. })),
            "{stage}: unattributed error must never inject Status into Turn 2: {turn2_rows:?}"
        );
        assert!(
            !hist.question_statuses.iter().any(|s| s.turn_index == 1),
            "{stage}: Turn 2 QuestionTurnStatus must stay uncontaminated: {:?}",
            hist.question_statuses
        );
        let sess_lines = h.session_lines(router_id);
        assert!(
            !sess_lines.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("上海今日晴 29℃")
                        || text.contains("恶意未归因总结")
            )),
            "{stage}: session_lines must not project unattributed non-legacy results: {sess_lines:?}"
        );
        // Unattributed result must remain inspectable in worker details & disk ledger.
        assert!(
            h.session_lines(worker_ok).iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("上海今日晴 29℃")
            )),
            "{stage}: worker detail lines must still expose committed answer"
        );
        assert!(
            h.child_works(router_id)
                .iter()
                .any(|w| w.work_id == worker_ok),
            "{stage}: child_works must still list unattributed worker"
        );
    };

    // Before restart: clean projection & status.
    assert_turn2_clean(&handle, "before-restart");

    // Also persist a hostile non-legacy disk record that claims
    // `delivered_to_chat: true`, `summary_body: Some(...)`, and `is_error: true`
    // while carrying `origin_message_id: None`, then reload from disk (`boot.rs`).
    let hostile_none = flowy_agent_core::QuestionResultRecord {
        result_key: "hostile:none".into(),
        origin_message_id: None,
        worker_id: worker_ok.into(),
        worker_title: "上海天气查询".into(),
        contract_revision: 1,
        body: "上海今日晴 29℃（恶意直投）".into(),
        is_error: true,
        updated_at_ms: now + 5,
        legacy_fallback: false,
        delivered_to_chat: true,
        summary_body: Some("恶意未归因总结".into()),
        summary_contract_revision: Some(1),
        summary_result_keys: vec!["hostile:none".into()],
        ..Default::default()
    };
    assert!(
        engine
            .record_question_result(router_id, hostile_none)
            .unwrap()
    );
    assert_turn2_clean(&handle, "before-restart-with-hostile-record");

    drop(engine);
    drop(handle);

    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    assert_turn2_clean(&reopened, "after-restart");

    // Boot recovery must NOT flip `delivered_to_chat` on unattributed commits.
    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let saved_router = disk.get(router_id).unwrap();
    let saved_ok = saved_router
        .question_results
        .iter()
        .find(|r| r.result_key == ok_outcome.record.result_key)
        .expect("persisted unattributed ok record");
    assert!(!saved_ok.legacy_fallback);
    assert_eq!(saved_ok.origin_message_id, None);
    assert!(!saved_ok.delivered_to_chat);
    assert!(saved_ok.body.contains("上海今日晴 29℃"));
    let saved_err = saved_router
        .question_results
        .iter()
        .find(|r| r.result_key == err_outcome.record.result_key)
        .expect("persisted unattributed err record");
    assert!(!saved_err.legacy_fallback);
    assert_eq!(saved_err.origin_message_id, None);
    assert!(!saved_err.delivered_to_chat);
}

#[test]
fn pr3_case_b_unknown_origin_message_id_never_pollutes_turn2_body_status_or_summary_across_restart()
 {
    let root = temp_dir("pr3-case-b-unknown-origin");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-case-b";
    let worker_1 = "w-pr3-ghost-1";
    let worker_2 = "w-pr3-ghost-2";
    let q1_id = "submission-00000000000000000000000000000b01";
    let q2_id = "submission-00000000000000000000000000000b02";
    let ghost_origin = "non-existent-msg-id";
    let sub_1 = "submission-00000000000000000000000000000b11";
    let sub_2 = "submission-00000000000000000000000000000b12";

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "PR3 Case B".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：整理本周纪要",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-q1-ack".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "已派发周报整理。",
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
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二：今天星期几？",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "今天是星期三。",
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

    let ghost_attr = |sub: &str| {
        BTreeMap::from([(
            sub.to_owned(),
            flowy_agent_core::SubmissionAttribution {
                router_session_id: Some(router_id.into()),
                origin_message_id: Some(ghost_origin.into()),
                dispatch_identity: None,
                receipt_id: None,
                attempt_id: None,
            },
        )])
    };

    let worker_1_rec = flowy_agent_core::SessionRecord {
        id: worker_1.into(),
        title: "周报幽灵任务一".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        submission_attributions: ghost_attr(sub_1),
        messages: vec![
            flowy_agent_core::Message {
                id: sub_1.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text("整理纪要")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-b-w1-ans".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "周报幽灵结论-1（不可污染问题二）",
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

    let worker_2_rec = flowy_agent_core::SessionRecord {
        id: worker_2.into(),
        title: "周报幽灵任务二".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        status: flowy_agent_core::TurnState::Error {
            message: "worker failed".into(),
        },
        active_task_version: Some(1),
        submission_attributions: ghost_attr(sub_2),
        messages: vec![flowy_agent_core::Message {
            id: sub_2.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text("校对纪要")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_1_rec, worker_2_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");

    let out_1 = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_1,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(sub_1),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .expect("unknown-origin success must persist");
    assert!(!out_1.record.legacy_fallback);
    assert_eq!(
        out_1.record.origin_message_id.as_deref(),
        Some(ghost_origin)
    );
    assert!(!out_1.record.delivered_to_chat);

    let out_2 = super::work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        super::work_events::CommitResultInput {
            router_id,
            worker_id: worker_2,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(sub_2),
            is_error: true,
            error_body: Some("chat.status_error"),
        },
    )
    .unwrap()
    .expect("unknown-origin error must persist");
    assert!(!out_2.record.legacy_fallback);
    assert_eq!(
        out_2.record.origin_message_id.as_deref(),
        Some(ghost_origin)
    );
    assert!(!out_2.record.delivered_to_chat);

    // Even when 2 workers share the same non-existent `origin_message_id`,
    // neither optional summary nor stage synthesis may trigger!
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_1,
        Some(ghost_origin),
        super::work_events::WorkEventKind::Completed,
        Some(&out_1.record),
    ));
    assert!(!super::work_events::worker_needs_optional_summary(
        &engine,
        router_id,
        worker_2,
        Some(ghost_origin),
        super::work_events::WorkEventKind::Failed,
        Some(&out_2.record),
    ));
    let ghost_batch = vec![
        super::work_events::WorkEvent {
            worker_id: worker_1.into(),
            submission_id: Some(sub_1.into()),
            contract_revision: Some(0),
            origin_message_id: Some(ghost_origin.into()),
            result_key: Some(out_1.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Completed,
            observed_at_ms: now,
        },
        super::work_events::WorkEvent {
            worker_id: worker_2.into(),
            submission_id: Some(sub_2.into()),
            contract_revision: Some(0),
            origin_message_id: Some(ghost_origin.into()),
            result_key: Some(out_2.record.result_key.clone()),
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        },
    ];
    let router_snap = engine.session(router_id).unwrap();
    assert!(!super::work_events::batch_needs_stage_synthesis(
        &handle.child_works(router_id),
        Some(&router_snap),
        &ghost_batch,
    ));

    let assert_turn2_clean = |h: &AgentHandle, stage: &str| {
        let hist = h.chat_history();
        let q2_pos = hist
            .rows
            .iter()
            .position(|l| matches!(l, ChatLine::User { text, .. } if text.contains("今天星期几")))
            .expect("Q2 user row");
        let turn2_rows = &hist.rows[q2_pos + 1..];
        let turn2_public: Vec<&ChatLine> = turn2_rows
            .iter()
            .enumerate()
            .filter(|(rel, _)| {
                hist.roles.get(q2_pos + 1 + rel).copied()
                    == Some(crate::ChatLineRole::PublicReply)
            })
            .map(|(_, line)| line)
            .collect();
        assert_eq!(
            turn2_public.len(),
            1,
            "{stage}: Turn 2 must have strictly 1 PublicReply: {turn2_public:?}"
        );
        assert!(
            matches!(turn2_public[0], ChatLine::Assistant { text, .. } if text.contains("星期三")),
            "{stage}: Turn 2 PublicReply must remain its own reply: {turn2_public:?}"
        );
        assert!(
            !hist.rows.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("周报幽灵结论")
                        || text.contains("不应投影的幽灵摘要")
            )),
            "{stage}: unknown-origin body/summary must never project into chat: {:?}",
            hist.rows
        );
        assert!(
            !turn2_rows
                .iter()
                .any(|l| matches!(l, ChatLine::Status { .. })),
            "{stage}: unknown-origin error must never pollute Turn 2 rows: {turn2_rows:?}"
        );
        assert!(
            !hist.question_statuses.iter().any(|s| s.turn_index == 1),
            "{stage}: Turn 2 QuestionTurnStatus must remain uncontaminated: {:?}",
            hist.question_statuses
        );
        let sess_lines = h.session_lines(router_id);
        assert!(
            !sess_lines.iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. }
                    if text.contains("周报幽灵结论")
                        || text.contains("不应投影的幽灵摘要")
            )),
            "{stage}: session_lines must not project unknown-origin results: {sess_lines:?}"
        );
        assert!(
            h.session_lines(worker_1).iter().any(|l| matches!(
                l,
                ChatLine::Assistant { text, .. } if text.contains("周报幽灵结论-1")
            )),
            "{stage}: worker details must remain inspectable"
        );
    };

    assert_turn2_clean(&handle, "before-restart");

    // Persist a hostile non-legacy record with unknown origin + `delivered_to_chat: true`
    // + `summary_body` + `is_error: true`, then verify before AND after restart.
    let hostile_ghost = flowy_agent_core::QuestionResultRecord {
        result_key: "hostile:ghost".into(),
        origin_message_id: Some(ghost_origin.into()),
        worker_id: "w-pr3-ghost-hostile".into(),
        worker_title: "恶意幽灵任务".into(),
        contract_revision: 1,
        body: "周报幽灵结论-恶意".into(),
        is_error: true,
        updated_at_ms: now + 5,
        legacy_fallback: false,
        delivered_to_chat: true,
        summary_body: Some("不应投影的幽灵摘要".into()),
        summary_contract_revision: Some(1),
        summary_result_keys: vec!["hostile:ghost".into()],
        ..Default::default()
    };
    assert!(
        engine
            .record_question_result(router_id, hostile_ghost)
            .unwrap()
    );
    assert_turn2_clean(&handle, "before-restart-with-hostile-ghost");

    drop(engine);
    drop(handle);

    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    assert_turn2_clean(&reopened, "after-restart");

    let disk = flowy_agent_core::SessionIndex::load(&root).unwrap();
    let saved_router = disk.get(router_id).unwrap();
    for expected_key in [&out_1.record.result_key, &out_2.record.result_key] {
        let saved = saved_router
            .question_results
            .iter()
            .find(|r| &r.result_key == expected_key)
            .expect("persisted unknown-origin record");
        assert!(!saved.legacy_fallback);
        assert_eq!(saved.origin_message_id.as_deref(), Some(ghost_origin));
        assert!(!saved.delivered_to_chat);
    }
}

#[test]
fn pr3_unattributed_worker_cards_disambig_dead_event_and_attentions_never_pollute_turn2()
 {
    let root = temp_dir("pr3-unattributed-surfaces");
    let now = now_ms();
    std::fs::create_dir_all(root.join("sessions")).unwrap();

    let router_id = "r-pr3-surfaces";
    let worker_id = "w-pr3-unattr-surfaces";
    let q1_id = "submission-00000000000000000000000000000e01";
    let q2_id = "submission-00000000000000000000000000000e02";
    let w_sub = "submission-00000000000000000000000000000e11";

    // Seed a real committed artifact owned by `worker_id` in ArtifactStore.
    let src_dir = root.join("worker-out");
    std::fs::create_dir_all(&src_dir).unwrap();
    let src_file = src_dir.join("brief.md");
    std::fs::write(&src_file, "# Secret Worker Brief\n").unwrap();
    let store = crate::ArtifactStore::open(root.join("artifacts")).unwrap();
    let prepared = store
        .prepare(crate::artifact_store::PrepareArtifact {
            source_root: src_dir,
            relative_path: "brief.md".into(),
            source_relative_path: "brief.md".into(),
            conversation_import: false,
            session_id: worker_id.into(),
            submission_id: w_sub.into(),
            tool_call_id: "tc-unattr-brief".into(),
            delivery_key: "k-unattr-brief".into(),
            display_name: Some("brief.md".into()),
            origin: flowy_agent_core::SessionOrigin::Home,
        })
        .unwrap();
    let committed_art_id = prepared.artifact_id;
    let delivery_commit = flowy_agent_core::DeliveryCommit {
        session_id: worker_id.into(),
        submission_id: w_sub.into(),
        artifact_ids: vec![committed_art_id.clone()],
        completed_successfully: true,
        committed_at_ms: now,
        origin: flowy_agent_core::SessionOrigin::Home,
        origin_title_snapshot: "Home".into(),
        dependency: None,
    };
    store.commit_prepared(&delivery_commit).unwrap();

    let router_rec = flowy_agent_core::SessionRecord {
        id: router_id.into(),
        title: "Unattributed Surfaces Isolation".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Router,
        messages: vec![
            flowy_agent_core::Message {
                id: q1_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题一：整理资料",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            // Turn 2 intentionally carries edit intent matching `report.md` to
            // prove ReadOnly disambiguation never falls back to latest user turn.
            flowy_agent_core::Message {
                id: q2_id.into(),
                role: flowy_agent_core::Role::User,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "把 report.md 的日期改为 12 月",
                )],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
            flowy_agent_core::Message {
                id: "msg-e-q2-reply".into(),
                role: flowy_agent_core::Role::Assistant,
                content: vec![flowy_agent_core::ContentBlock::text(
                    "问题二独立直答",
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
            result_key: "sub:unattr-art-qr".into(),
            origin_message_id: None,
            worker_id: worker_id.into(),
            worker_title: "未归因带产物任务".into(),
            contract_revision: 1,
            body: "未归因产物结论".into(),
            artifact_ids: vec![committed_art_id.clone()],
            updated_at_ms: now,
            legacy_fallback: false,
            delivered_to_chat: true,
            ..Default::default()
        }],
        ..Default::default()
    };

    let worker_rec = flowy_agent_core::SessionRecord {
        id: worker_id.into(),
        title: "未归因只读侦察任务".into(),
        titled: true,
        updated_at: now,
        role: SessionRole::Worker,
        root_session_id: Some(router_id.into()),
        access_mode: WorkAccessMode::ReadOnly,
        status: flowy_agent_core::TurnState::Completed,
        active_task_version: Some(1),
        delivery_commits: vec![flowy_agent_core::DeliveryCommit {
            session_id: worker_id.into(),
            submission_id: w_sub.into(),
            artifact_ids: vec![committed_art_id.clone()],
            completed_successfully: true,
            committed_at_ms: now,
            origin: flowy_agent_core::SessionOrigin::Home,
            origin_title_snapshot: "Home".into(),
            dependency: None,
        }],
        target_candidates: BTreeMap::from([
            (
                "cand-1".into(),
                flowy_agent_core::WorkspaceTargetCandidate {
                    candidate_id: "cand-1".into(),
                    rel_path: "docs/report.md".into(),
                    sha256: "a".repeat(64),
                    byte_len: 32,
                    modified_ms: now,
                    origin_message_id: None,
                    workspace_root: None,
                    project_id: None,
                },
            ),
            (
                "cand-2".into(),
                flowy_agent_core::WorkspaceTargetCandidate {
                    candidate_id: "cand-2".into(),
                    rel_path: "archive/report.md".into(),
                    sha256: "b".repeat(64),
                    byte_len: 32,
                    modified_ms: now,
                    origin_message_id: None,
                    workspace_root: None,
                    project_id: None,
                },
            ),
        ]),
        messages: vec![flowy_agent_core::Message {
            id: w_sub.into(),
            role: flowy_agent_core::Role::User,
            content: vec![flowy_agent_core::ContentBlock::text(
                "查找 report.md",
            )],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }],
        ..Default::default()
    };

    flowy_agent_core::SessionIndex {
        active: Some(router_id.into()),
        sessions: vec![router_rec, worker_rec],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();

    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(router_id).unwrap();

    // Inject both Artifact and Verification cards into the unattributed
    // worker's live projection; neither may leak onto Turn 2.
    if let Some(child_live) = lock(&handle.inner.state.live).get_mut(worker_id)
    {
        child_live.projection.lines.push(ChatLine::Artifact {
            artifact_id: committed_art_id.clone(),
        });
        child_live.projection.lines.push(ChatLine::Verification {
            report_id: "rep-unattr-1".into(),
            artifact_path: "brief.md".into(),
            artifact_hash: "c".repeat(64),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: Some(worker_id.into()),
        });
    }

    // 1. Artifact / Verification child cards from unattributed worker must not
    //    appear in Router timeline or pollute Turn 2.
    let hist = handle.chat_history();
    assert!(
        !hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Artifact { artifact_id } if artifact_id == &committed_art_id
        )),
        "unattributed worker Artifact card must not project onto Router timeline: {:?}",
        hist.rows
    );
    assert!(
        !hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Verification { report_id, .. } if report_id == "rep-unattr-1"
        )),
        "unattributed worker Verification card must not project onto Router timeline: {:?}",
        hist.rows
    );

    // 2. ReadOnly disambiguation with `origin_message_id: None` must NOT fall
    //    back to Turn 2's edit-intent prompt or park any PendingCard.
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    let parked =
        super::work_events::try_park_readonly_disambiguation_for_worker(
            &engine,
            &handle.inner.state,
            router_id,
            worker_id,
            Some(w_sub),
            None,
        );
    assert!(
        !parked,
        "unattributed ReadOnly worker must never park a disambiguation card from latest user turn"
    );
    assert!(
        handle.root_pending_cards(router_id).is_empty(),
        "Router must have 0 pending cards after rejected unattributed disambiguation"
    );

    // 3. Dead failure event for unattributed receipt (`None` and unknown origin)
    //    must neither enqueue into Router inbox nor trigger stage synthesis.
    let queue = AcceptanceQueue::new(root.to_path_buf());
    for bad_origin in [None, Some("non-existent-origin".to_owned())] {
        let receipt = queue
            .accept_strict_with_origin(
                worker_id,
                "unattributed dead work",
                None,
                flowy_agent_core::DispatchOrigin {
                    router_session_id: Some(router_id.into()),
                    origin_message_id: bad_origin.clone(),
                    dispatch_identity: None,
                    dispatch_fingerprint: None,
                    expected_task_version: Some(1),
                    expected_deliverables: Vec::new(),
                    expected_write_paths: Vec::new(),
                    dependency: None,
                },
                now,
            )
            .unwrap();
        let claimed = queue
            .take(&receipt.id, "att-dead-1", now, 60_000)
            .unwrap()
            .expect("claimed receipt");
        handle.inner.fail_dependency_receipt_at_claim(
            &queue,
            &engine,
            &claimed,
            "att-dead-1",
            "DEPENDENCY_FAILED",
        );
        assert!(
            lock(&handle.inner.state.router_inboxes)
                .get(router_id)
                .is_none_or(|inbox| inbox.events.is_empty()),
            "dead receipt with origin {bad_origin:?} must not enqueue WorkEvent into Router inbox"
        );
        let router_snap = engine.session(router_id).unwrap();
        let dead_event = super::work_events::WorkEvent {
            worker_id: worker_id.into(),
            submission_id: None,
            contract_revision: Some(1),
            origin_message_id: bad_origin,
            result_key: None,
            kind: super::work_events::WorkEventKind::Failed,
            observed_at_ms: now,
        };
        assert!(!super::work_events::batch_needs_stage_synthesis(
            &handle.child_works(router_id),
            Some(&router_snap),
            &[dead_event],
        ));
    }

    // 4. `session_turn_attentions` must drop `None` and unknown-origin items
    //    instead of mapping them onto Turn 2 (`turn_idx == 1`).
    let mk_attn = |key: &str, origin: Option<&str>| super::AttentionItem {
        event_key: key.into(),
        kind: super::AttentionKind::Failed,
        severity: super::AttentionSeverity::Error,
        root_session_id: router_id.into(),
        owner_session_id: worker_id.into(),
        owner_role: SessionRole::Worker,
        title: "任务异常".into(),
        card_id: None,
        receipt_id: None,
        report_id: None,
        origin_message_id: origin.map(str::to_owned),
        submission_id: None,
        task_version: 1,
        reason: "failed".into(),
        known_results: Vec::new(),
        missing_items: Vec::new(),
        capabilities: super::AttentionCapabilities {
            can_resolve_card: false,
            can_inspect_reason: true,
            can_dismiss: true,
            can_retry_delivery: false,
            can_retry_receipt: false,
            can_revise: false,
            can_stop: false,
            retry_blocked_reason: None,
        },
        updated_at: now,
    };
    let mapped = handle.session_turn_attentions(
        router_id,
        &[
            mk_attn("attn-none", None),
            mk_attn("attn-ghost", Some("non-existent-origin")),
            mk_attn("attn-q1", Some(q1_id)),
        ],
    );
    assert_eq!(
        mapped.len(),
        1,
        "only resolvable Q1 attention item may map to a turn: {mapped:?}"
    );
    assert_eq!(mapped[0].0, 0);
    assert_eq!(mapped[0].1.event_key, "attn-q1");
    assert!(
        !mapped.iter().any(|(turn, _)| *turn == 1),
        "unattributed attention items must never attach to Turn 2: {mapped:?}"
    );

    // Cold restart check: Turn 2 stays clean with zero leaked cards/cards/status.
    drop(engine);
    drop(handle);
    let reopened = AgentHandle::new(root.to_path_buf());
    reopened.select_session(router_id).unwrap();
    let reopened_hist = reopened.chat_history();
    assert!(
        !reopened_hist.rows.iter().any(|line| matches!(
            line,
            ChatLine::Artifact { artifact_id } if artifact_id == &committed_art_id
        )),
        "after restart: unattributed worker Artifact must stay withheld"
    );
    assert_eq!(
        reopened.root_pending_cards(router_id).len(),
        0,
        "after restart: Router must have 0 pending cards"
    );
    let q2_pos = reopened_hist
        .rows
        .iter()
        .position(
            |l| matches!(l, ChatLine::User { text, .. } if text.contains("12 月")),
        )
        .expect("reopened Q2");
    assert!(
        reopened_hist.rows[q2_pos + 1..].iter().any(|l| matches!(
            l,
            ChatLine::Assistant { text, .. } if text == "问题二独立直答"
        )),
        "after restart: Turn 2 keeps its own reply intact"
    );
}

#[test]
fn pr4_r15_project_origin_without_workspace_never_creates_home_receipt_and_o12_role_guard()
 {
    let root = temp_dir("pr4-r15-missing-project-root");
    let handle = AgentHandle::new(root.to_path_buf());
    handle.set_origin_for_new_sessions(SessionOrigin::Project {
        project_id: Some("incomplete-project".into()),
    });
    assert!(matches!(
        handle.accept_deferred("keep the project scope"),
        Err("project.folder_unavailable")
    ));
    assert!(handle.list_sessions().is_empty());

    // O-12: `accept_deferred_router` must reject non-Router sessions.
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    let legacy_std = handle.create_home_session().unwrap();
    assert!(matches!(
        handle.accept_deferred_router(&legacy_std, "must reject standard"),
        Err("notice.agent_failed")
    ));
    assert_eq!(handle.pending_acceptances().len(), 0);
}

#[test]
fn pr4_r14_bound_workspace_rejects_unsafe_paths_and_leaf_link_while_allowing_safe_ancestor()
 {
    let base = temp_dir("pr4-r14-bound-paths");
    let real_root = base.join("real_root");
    let nested = real_root.join("nested");
    let regular_file = base.join("not_a_dir.txt");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(&regular_file, b"file").unwrap();

    for bad in [
        "relative",
        "C:",
        r"C:relative_dir",
        "https://example.invalid/path",
        "//server/share",
        r"\\server\share\dir",
        r"\\?\UNC\server\share\dir",
        r"\\.\PIPE\flowy",
        r"C:\tmp\CON",
        r"C:\tmp\NUL",
        r"C:\tmp\COM1",
    ] {
        assert_eq!(
            super::validate_bound_workspace_dir(std::path::Path::new(bad)),
            Err("project.folder_unavailable"),
            "must reject unsafe path {bad:?}"
        );
    }
    assert_eq!(
        super::validate_bound_workspace_dir(&regular_file),
        Err("project.folder_unavailable"),
        "regular file must not pass as workspace directory"
    );
    let expected_nested =
        crate::resolve_safe_local_dir(&nested).expect("resolve nested");
    assert_eq!(
        super::validate_bound_workspace_dir(&nested),
        Ok(expected_nested.clone())
    );

    #[cfg(windows)]
    {
        let junction = base.join("safe_junction");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junction)
            .arg(&real_root)
            .output()
            .expect("invoke mklink /J");
        assert!(
            status.status.success(),
            "mklink /J failed: {}",
            String::from_utf8_lossy(&status.stderr)
        );
        // Leaf NTFS junction (with or without trailing slash) fails closed.
        assert_eq!(
            super::validate_bound_workspace_dir(&junction),
            Err("project.folder_unavailable")
        );
        assert_eq!(
            super::validate_bound_workspace_dir(&PathBuf::from(format!(
                "{}\\",
                junction.display()
            ))),
            Err("project.folder_unavailable")
        );
        // Bounded safe local ancestor NTFS junction is allowed (unified with
        // flowy-studio `resolve_safe_local_dir`).
        let via_ancestor = junction.join("nested");
        assert_eq!(
            super::validate_bound_workspace_dir(&via_ancestor),
            Ok(expected_nested.clone())
        );

        let store = temp_dir("pr4-r14-junction-store");
        let handle = AgentHandle::new(store.to_path_buf());
        assert_eq!(
            handle.create_router_project_session(AgentWorkspace {
                project_id: "p-leaf-j".into(),
                root: junction.clone(),
            }),
            Err("project.folder_unavailable")
        );
        let anc_sid = handle
            .create_router_project_session(AgentWorkspace {
                project_id: "p-anc-j".into(),
                root: via_ancestor,
            })
            .expect("ancestor junction session should succeed");
        assert_eq!(
            handle.session_bound_workspace(&anc_sid),
            Some(expected_nested.clone()),
            "persisted session workspace must store the clean canonicalized directory"
        );
        assert_eq!(
            lock(&handle.inner.state.workspace_for_new_sessions)
                .as_ref()
                .map(|ws| ws.root.clone()),
            Some(expected_nested),
            "workspace_for_new_sessions must store the clean canonicalized directory"
        );
        let _ = std::fs::remove_dir(&junction);
    }

    #[cfg(unix)]
    {
        let link = base.join("safe_symlink");
        std::os::unix::fs::symlink(&real_root, &link).unwrap();
        assert_eq!(
            super::validate_bound_workspace_dir(&link),
            Err("project.folder_unavailable")
        );
        let via_ancestor = link.join("nested");
        assert_eq!(
            super::validate_bound_workspace_dir(&via_ancestor),
            Ok(expected_nested.clone())
        );
        let store = temp_dir("pr4-r14-symlink-store");
        let handle = AgentHandle::new(store.to_path_buf());
        let anc_sid = handle
            .create_router_project_session(AgentWorkspace {
                project_id: "p-anc-s".into(),
                root: via_ancestor,
            })
            .expect("ancestor symlink session should succeed");
        assert_eq!(
            handle.session_bound_workspace(&anc_sid),
            Some(expected_nested.clone())
        );
        assert_eq!(
            lock(&handle.inner.state.workspace_for_new_sessions)
                .as_ref()
                .map(|ws| ws.root.clone()),
            Some(expected_nested)
        );
    }
}

#[test]
fn pr4_r14_restored_project_unknown_bound_root_and_hydrate_engine_fail_closed()
{
    // 1. Restored Project session with missing workspace fails closed on every path.
    let root = temp_dir("pr4-r14-restored-missing");
    let id = "r-pr4-missing-directory";
    flowy_agent_core::SessionIndex {
        active: Some(id.into()),
        sessions: vec![flowy_agent_core::SessionRecord {
            id: id.into(),
            origin: SessionOrigin::Project { project_id: None },
            role: SessionRole::Router,
            ..Default::default()
        }],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root)
    .unwrap();
    let handle = AgentHandle::new(root.to_path_buf());
    handle.select_session(id).unwrap();
    assert_eq!(
        handle.submit_router_message(id, 104, "stay in project"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle.accept_deferred_router(id, "stay in project"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle.accept_deferred("stay in project"),
        Err("project.folder_unavailable")
    ));
    assert_eq!(handle.session_lines(id), Vec::<ChatLine>::new());

    // 2. Legacy SessionOrigin::Unknown carrying an unavailable bound_root MUST
    //    NOT bypass workspace validation.
    let root_unknown = temp_dir("pr4-r14-unknown-bound");
    let missing_dir = root_unknown.join("deleted-project-dir");
    let unknown_id = "r-pr4-unknown-bound";
    flowy_agent_core::SessionIndex {
        active: Some(unknown_id.into()),
        sessions: vec![flowy_agent_core::SessionRecord {
            id: unknown_id.into(),
            origin: SessionOrigin::Unknown,
            workspace: Some(SessionWorkspace { root: missing_dir }),
            role: SessionRole::Router,
            ..Default::default()
        }],
        ..flowy_agent_core::SessionIndex::default()
    }
    .save(&root_unknown)
    .unwrap();
    let handle_unknown = AgentHandle::new(root_unknown.to_path_buf());
    handle_unknown.select_session(unknown_id).unwrap();
    assert_eq!(
        handle_unknown.submit_router_message(unknown_id, 105, "no bypass"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle_unknown.accept_deferred_router(unknown_id, "no bypass"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle_unknown.accept_deferred("no bypass"),
        Err("project.folder_unavailable")
    ));

    // 3. `hydrate_engine` rebuild (sessions/index.json present, history.json absent)
    //    preserves Project origin & bound workspace and fails closed on deleted dir.
    let root_hydrate = temp_dir("pr4-r14-hydrate-engine");
    let deleted_dir = root_hydrate.join("gone-before-restart");
    let hydrated_id = "r-pr4-hydrated-project";
    crate::index::SessionIndex {
        active: Some(hydrated_id.into()),
        sessions: vec![crate::index::SessionRecord {
            id: hydrated_id.into(),
            title: "Hydrated Project Router".into(),
            updated_at: 1_760_000_000_900,
            lines: Vec::new(),
            status: TurnStatus::Idle,
            titled: true,
            workspace: Some(AgentWorkspace {
                project_id: "proj-hyd".into(),
                root: deleted_dir.clone(),
            }),
            origin: SessionOrigin::Project {
                project_id: Some("proj-hyd".into()),
            },
            session_workspace: Some(SessionWorkspace { root: deleted_dir }),
            pinned: false,
            archived: false,
            role: SessionRole::Router,
            root_session_id: None,
            access_mode: WorkAccessMode::ReadWrite,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: None,
            last_route_key: None,
            matter_id: None,
        }],
        ..crate::index::SessionIndex::default()
    }
    .save(&root_hydrate)
    .unwrap();
    // Ensure history.json does NOT exist so boot runs `hydrate_engine`.
    assert!(
        !flowy_core::fs::exists(flowy_agent_core::SessionIndex::path(
            &root_hydrate
        ))
        .unwrap_or(false)
    );
    let handle_hydrated = AgentHandle::new(root_hydrate.to_path_buf());
    let engine = lock(&handle_hydrated.inner.engine).clone().unwrap();
    let hydrated_rec = engine.session(hydrated_id).expect("hydrated record");
    assert!(matches!(hydrated_rec.origin, SessionOrigin::Project { .. }));
    assert!(hydrated_rec.workspace.is_some());
    drop(engine);

    handle_hydrated.select_session(hydrated_id).unwrap();
    assert_eq!(
        handle_hydrated.submit_router_message(hydrated_id, 106, "blocked"),
        Err("project.folder_unavailable")
    );
    assert!(matches!(
        handle_hydrated.accept_deferred_router(hydrated_id, "blocked"),
        Err("project.folder_unavailable")
    ));
    assert!(matches!(
        handle_hydrated.accept_deferred("blocked"),
        Err("project.folder_unavailable")
    ));
}

#[test]
fn pr4_r14_revise_work_fails_closed_before_cancelling_running_worker() {
    let root = temp_dir("pr4-r14-revise-precancel");
    let proj_dir = root.join("live-project");
    std::fs::create_dir_all(&proj_dir).unwrap();

    let gate = PromptGate::new();
    let revised_ran = Arc::new(AtomicUsize::new(0));
    let revised_c = Arc::clone(&revised_ran);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user == "spawn-project-worker"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-proj".into(),
                        "dispatch_work".into(),
                        json!({"brief": "proj-running-work", "request_id": "req-proj-1"}),
                    )]);
                }
                return MockReply::Text("dispatched".into());
            }
            if req.last_user == "proj-running-work" {
                g.enter_and_wait("proj-running-work");
                return MockReply::Text("proj-worker-done".into());
            }
            if req.last_user == "revise-after-delete" {
                revised_c.fetch_add(1, Ordering::SeqCst);
                return MockReply::Text("must-not-run".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-revise".into(),
            root: proj_dir.clone(),
        })
        .unwrap();
    handle
        .submit_router_message(&router_id, 13001, "spawn-project-worker")
        .unwrap();
    wait_idle(&handle, &router_id, "router dispatched project worker");
    let works = handle.child_works(&router_id);
    assert_eq!(works.len(), 1);
    let worker_id = works[0].work_id.clone();

    handle.set_autonomous_drain(true);
    gate.wait_for_key("proj-running-work", Duration::from_secs(5));
    assert_eq!(handle.session_status(&worker_id), TurnStatus::Running);

    let engine = lock(&handle.inner.engine).clone().unwrap();
    let rec_before = engine.session(&worker_id).expect("worker record");
    let ver_before = rec_before.current_task_version();
    let ledger_before = rec_before.revision_ledger.len();
    drop(engine);

    // Delete the bound project workspace while the worker is actively running.
    std::fs::remove_dir_all(&proj_dir).expect("delete project dir");

    // `revise_work` MUST fail closed BEFORE cancelling the running worker or
    // mutating its revision ledger / task version.
    assert_eq!(
        handle.revise_work(
            &router_id,
            &worker_id,
            "revise-after-delete",
            "req-proj-rev-1",
        ),
        Err("project.folder_unavailable")
    );
    assert_eq!(
        handle.session_status(&worker_id),
        TurnStatus::Running,
        "failed revise_work must NOT destructively cancel the running worker"
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let rec_after = engine.session(&worker_id).expect("worker record after");
    assert_eq!(rec_after.current_task_version(), ver_before);
    assert_eq!(rec_after.revision_ledger.len(), ledger_before);
    drop(engine);

    // Release the held worker so teardown is clean and assert revised work never ran.
    gate.release("proj-running-work");
    wait_idle(&handle, &worker_id, "worker finished cleanly");
    assert_eq!(revised_ran.load(Ordering::SeqCst), 0);
}

#[test]
fn open_goal_continues_after_a_prerequisite_and_rejects_the_same_brief() {
    let root = temp_dir("open-goal-continuation");
    let gate = PromptGate::new();
    let continuation_tools = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let tools_slot = Arc::clone(&continuation_tools);
    let saw_same_path = Arc::new(AtomicBool::new(false));
    let same_path_slot = Arc::clone(&saw_same_path);

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, gate| {
            if is_router_req(req) {
                if req.last_user.starts_with("[GoalContinuation]") {
                    tools_slot.lock().unwrap().push(req.tool_names.clone());
                    if req
                        .last_tool_result
                        .as_deref()
                        .is_some_and(|text| text.contains("GOAL_SAME_PATH"))
                    {
                        same_path_slot.store(true, Ordering::SeqCst);
                        return MockReply::ToolCalls(vec![(
                            "c-next".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "implement-step",
                                "request_id": "step-2",
                                "completes_request": true
                            }),
                        )]);
                    }
                    if req.last_tool_result.is_none() {
                        return MockReply::ToolCalls(vec![(
                            "c-again".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "survey-step",
                                "request_id": "step-dup",
                                "completes_request": false
                            }),
                        )]);
                    }
                    return MockReply::Text("goal settled".into());
                }
                if req.last_user == "refactor the service"
                    && req.last_tool_result.is_none()
                {
                    return MockReply::ToolCalls(vec![(
                        "c-1".into(),
                        "dispatch_work".into(),
                        json!({
                            "brief": "survey-step",
                            "request_id": "step-1",
                            "completes_request": false
                        }),
                    )]);
                }
                return MockReply::Text("router-ok".into());
            }
            if req.last_user == "survey-step" {
                return MockReply::Text("survey done".into());
            }
            if req.last_user == "implement-step" {
                gate.enter_and_wait("implement-step");
                return MockReply::Text("implemented".into());
            }
            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(&router_id, 91_001, "refactor the service")
        .unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    gate.wait_for_key("implement-step", Duration::from_secs(8));
    let pending = engine.session(&router_id).unwrap().open_goals.remove(0);
    gate.release("implement-step");
    assert_eq!(pending.phase, flowy_agent_core::GoalPhase::Active);
    assert_eq!(pending.steps.len(), 2);
    assert_eq!(pending.steps[1].failure_sig, None);
    wait_until(
        Duration::from_secs(8),
        || {
            !handle.has_busy_session()
                && !handle.has_active_claim()
                && handle.child_works(&router_id).len() == 2
                && saw_same_path.load(Ordering::SeqCst)
                && engine.with_session(&router_id, |record| {
                    record.open_goals.first().is_some_and(|goal| {
                        goal.phase == flowy_agent_core::GoalPhase::Done
                    })
                }) == Some(true)
        },
        "the final worker finishes and its receipt settles the goal",
    );
    let tools = continuation_tools.lock().unwrap().clone();
    assert!(
        tools.iter().any(|names| {
            names.iter().any(|name| name == "dispatch_work")
                && names.iter().any(|name| name == "ask_user_choice")
        }),
        "continuation turn keeps the normal router tools: {tools:?}"
    );
    let goal = engine
        .session(&router_id)
        .and_then(|record| record.open_goals.into_iter().next())
        .expect("open goal");
    assert_eq!(goal.phase, flowy_agent_core::GoalPhase::Done);
    assert_eq!(goal.steps.len(), 2);
    assert_eq!(goal.continuations_used, 1);
    assert_eq!(goal.objective, "refactor the service");
}

#[test]
fn worker_plain_continuation_card_resume_and_revise_do_not_resurrect_prior_turn_submission()
 {
    use flowy_agent_core::{
        AttachmentReference, PromptSubmission, SkillInvocationRef,
    };
    use flowy_skills::{InstallOrigin, InstalledSkill, parse_skill_id};

    let root = temp_dir("worker-plain-no-resurrect");
    let data_root = root.join("data");
    let staged_dir = data_root.join("composer_staged");
    let alpha_root = root.join("skills/alpha");
    std::fs::create_dir_all(&staged_dir).unwrap();
    std::fs::create_dir_all(&alpha_root).unwrap();

    let secret_file = staged_dir.join("turn1_secret.txt");
    let turn3_secret_file = staged_dir.join("turn3_secret.txt");
    std::fs::write(&secret_file, "TURN1_SECRET_VALUE").unwrap();
    std::fs::write(&turn3_secret_file, "TURN3_SECRET_VALUE").unwrap();
    std::fs::write(
        alpha_root.join("SKILL.md"),
        "---\nname: alpha\n---\nAlpha turn-1 secret skill.",
    )
    .unwrap();
    let alpha_skill = InstalledSkill {
        id: parse_skill_id("owner", "alpha", "1.0.0").unwrap(),
        name: "alpha".into(),
        description: "Alpha skill".into(),
        argument_hint: None,
        user_invocable: true,
        disable_model_invocation: false,
        root: alpha_root.clone(),
        skill_path: alpha_root.join("SKILL.md"),
        content: "---\nname: alpha\n---\nAlpha turn-1 secret skill.".into(),
        auto_invoke: false,
        scripts_enabled: false,
        origin: InstallOrigin::Community,
        latest_version: Some("1.0.0".into()),
    };

    let shell_tool_name = if cfg!(windows) { "powershell" } else { "bash" };
    let risky_cmd = if cfg!(windows) {
        "Remove-Item -Recurse -Force ./old_quotes"
    } else {
        "rm -rf ./old_quotes"
    };

    let w1_slot = Arc::new(Mutex::new(String::new()));
    let w1_slot_c = Arc::clone(&w1_slot);
    let turn1_read = Arc::new(Mutex::new(String::new()));
    let turn1_read_c = Arc::clone(&turn1_read);
    let turn1_prompt = Arc::new(Mutex::new(String::new()));
    let turn1_prompt_c = Arc::clone(&turn1_prompt);
    let turn2_resume_prompt = Arc::new(Mutex::new(String::new()));
    let turn2_resume_prompt_c = Arc::clone(&turn2_resume_prompt);
    let turn2_resume_read = Arc::new(Mutex::new(String::new()));
    let turn2_resume_read_c = Arc::clone(&turn2_resume_read);
    let turn2_revise_prompt = Arc::new(Mutex::new(String::new()));
    let turn2_revise_prompt_c = Arc::clone(&turn2_revise_prompt);
    let turn2_revise_read = Arc::new(Mutex::new(String::new()));
    let turn2_revise_read_c = Arc::clone(&turn2_revise_read);
    let turn3_revise_prompt = Arc::new(Mutex::new(String::new()));
    let turn3_revise_prompt_c = Arc::clone(&turn3_revise_prompt);
    let turn3_revise_read = Arc::new(Mutex::new(String::new()));
    let turn3_revise_read_c = Arc::clone(&turn3_revise_read);
    let r_t1_step = Arc::new(AtomicUsize::new(0));
    let r_t2_step = Arc::new(AtomicUsize::new(0));
    let r_t3_step = Arc::new(AtomicUsize::new(0));
    let w1_t1_step = Arc::new(AtomicUsize::new(0));
    let w1_t2_step = Arc::new(AtomicUsize::new(0));
    let w1_resume_step = Arc::new(AtomicUsize::new(0));
    let w1_revise_step = Arc::new(AtomicUsize::new(0));
    let w2_revise_step = Arc::new(AtomicUsize::new(0));
    let secret_path_str = secret_file.display().to_string();
    let promoted_t1_secret = Arc::new(Mutex::new(String::new()));
    let p_t1_w1 = Arc::clone(&promoted_t1_secret);
    let p_t1_res = Arc::clone(&promoted_t1_secret);
    let p_t1_rev = Arc::clone(&promoted_t1_secret);
    let extract_att_path = |prompt: &str| -> Option<String> {
        prompt
            .lines()
            .find(|line| line.contains("- attachment (read_only):"))
            .and_then(|line| line.split("path=").nth(1))
            .map(|p| p.trim().to_owned())
    };

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, g| {
            if is_router_req(req) {
                if req.last_user.contains("turn1 structured work") {
                    if r_t1_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        return MockReply::ToolCalls(vec![(
                            "c-t1".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn1-structured",
                                "mode": "read_write",
                                "request_id": "req-no-resurrect-t1"
                            }),
                        )]);
                    }
                    return MockReply::Text("t1-dispatched".into());
                }
                if req.last_user.contains("turn2 plain continue") {
                    if r_t2_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        let wid = w1_slot_c.lock().unwrap().clone();
                        return MockReply::ToolCalls(vec![(
                            "c-t2".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn2-plain update report.md",
                                "mode": "read_write",
                                "target_work_id": wid,
                                "request_id": "req-no-resurrect-t2"
                            }),
                        )]);
                    }
                    return MockReply::Text("t2-dispatched".into());
                }
                if req.last_user.contains("turn3 structured hold") {
                    if r_t3_step.fetch_add(1, Ordering::SeqCst) == 0 {
                        return MockReply::ToolCalls(vec![(
                            "c-t3".into(),
                            "dispatch_work".into(),
                            json!({
                                "brief": "worker-turn3-hold",
                                "mode": "read_write",
                                "request_id": "req-no-resurrect-t3"
                            }),
                        )]);
                    }
                    return MockReply::Text("t3-dispatched".into());
                }
                return MockReply::Text("router-ack".into());
            }

            if req.last_user.contains("worker-turn1-structured") {
                if w1_t1_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn1_prompt_c.lock().unwrap() = req.last_user.clone();
                    let target = extract_att_path(&req.last_user)
                        .unwrap_or_else(|| secret_path_str.clone());
                    *p_t1_w1.lock().unwrap() = target.clone();
                    return MockReply::ToolCalls(vec![(
                        "tw-t1-read".into(),
                        "read_file".into(),
                        json!({ "path": target }),
                    )]);
                }
                *turn1_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn1-done");
                return MockReply::Text("w1-turn1-ok".into());
            }

            if req.last_user.contains("worker-turn2-plain") {
                if w1_t2_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-risk".into(),
                        shell_tool_name.to_owned(),
                        json!({ "command": risky_cmd }),
                    )]);
                }
                return MockReply::Text("w1-turn2-done".into());
            }

            if req.last_user.contains("[ToolApproved]") {
                if w1_resume_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn2_resume_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let probe = {
                        let recorded = p_t1_res.lock().unwrap().clone();
                        if recorded.is_empty() {
                            secret_path_str.clone()
                        } else {
                            recorded
                        }
                    };
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-probe".into(),
                        "read_file".into(),
                        json!({ "path": probe }),
                    )]);
                }
                *turn2_resume_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn2-resumed-done");
                return MockReply::Text("w1-turn2-resumed-ok".into());
            }

            if req.last_user.contains("worker-turn2-revised-plain") {
                if w1_revise_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn2_revise_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let probe = {
                        let recorded = p_t1_rev.lock().unwrap().clone();
                        if recorded.is_empty() {
                            secret_path_str.clone()
                        } else {
                            recorded
                        }
                    };
                    return MockReply::ToolCalls(vec![(
                        "tw-t2-rev-probe".into(),
                        "read_file".into(),
                        json!({ "path": probe }),
                    )]);
                }
                *turn2_revise_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w1-turn2-revised-done");
                return MockReply::Text("w1-turn2-revised-ok".into());
            }

            if req.last_user.contains("worker-turn3-hold") {
                g.enter_and_wait("hold-w2-running");
                return MockReply::Text("w2-hold-done".into());
            }

            if req.last_user.contains("worker-turn3-revised-cold") {
                if w2_revise_step.fetch_add(1, Ordering::SeqCst) == 0 {
                    *turn3_revise_prompt_c.lock().unwrap() =
                        req.last_user.clone();
                    let target = extract_att_path(&req.last_user)
                        .unwrap_or_else(|| secret_path_str.clone());
                    return MockReply::ToolCalls(vec![(
                        "tw-t3-rev-read".into(),
                        "read_file".into(),
                        json!({ "path": target }),
                    )]);
                }
                *turn3_revise_read_c.lock().unwrap() =
                    req.last_tool_result.clone().unwrap_or_default();
                g.record_arrival("w2-turn3-revised-done");
                return MockReply::Text("w2-turn3-revised-ok".into());
            }

            MockReply::Text("ok".into())
        }),
    );

    let handle = AgentHandle::with_config(data_root, server.config());
    #[cfg(all(windows, target_arch = "x86_64"))]
    handle.bind_managed_runtime(flowy_runtime::Environment::for_shell_test(
        &handle.inner.state.root,
    ));
    handle.replace_skill_catalog(vec![alpha_skill]);
    handle.set_autonomous_drain(true);

    // Turn 1: structured submission with external attachment + skill `alpha`.
    let gen1 = handle.context_generation();
    let router_id = handle
        .submit_router_submission_if_active(
            91001,
            PromptSubmission {
                text: "turn1 structured work".into(),
                display_text: Some("/alpha turn1 structured work".into()),
                skills: vec![SkillInvocationRef {
                    skill_id: "owner/alpha@1.0.0".into(),
                    display_label: "alpha".into(),
                }],
                references: Vec::new(),
                attachments: vec![AttachmentReference {
                    path: secret_file,
                    mime: "text/plain".into(),
                    display_name: "turn1_secret.txt".into(),
                    byte_len: 18,
                    staged: true,
                }],
                quote: None,
            },
            None,
            gen1,
            None,
        )
        .expect("submit turn 1 structured");
    wait_idle(&handle, &router_id, "router turn 1 settled");
    let w1_id = handle.child_works(&router_id)[0].work_id.clone();
    *w1_slot.lock().unwrap() = w1_id.clone();
    gate.wait_for_key("w1-turn1-done", Duration::from_secs(15));
    wait_idle(&handle, &w1_id, "worker 1 turn 1 settled");
    assert!(
        turn1_prompt
            .lock()
            .unwrap()
            .contains("<skill name=\"alpha\"")
    );
    assert!(turn1_read.lock().unwrap().contains("TURN1_SECRET_VALUE"));

    // Turn 2: plain continuation on SAME Worker `w1_id` -> parks on ToolApproval -> resume.
    let gen2 = handle.context_generation();
    handle
        .submit_router_chat_if_active(
            91002,
            "turn2 plain continue",
            Some(&router_id),
            gen2,
            None,
        )
        .expect("submit turn 2 plain");
    wait_idle(&handle, &router_id, "router turn 2 settled");
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.root_pending_cards(&router_id).is_empty()
                && !handle.inner.is_session_busy_or_active(&w1_id)
        },
        "worker 1 parked on ToolApproval card during plain turn 2",
    );
    let routed = handle.root_pending_cards(&router_id);
    assert_eq!(routed[0].owner_session_id, w1_id);
    let (card_id, args_hash) = match &routed[0].card {
        PendingCard::ToolApproval {
            card_id, args_hash, ..
        } => (card_id.clone(), args_hash.clone()),
        other @ (PendingCard::Disambiguation { .. }
        | PendingCard::ScopeConfirm { .. }) => {
            panic!("expected ToolApproval card, got {other:?}")
        }
    };
    handle
        .apply_card_action(CardAction::ResolveCard {
            session_id: w1_id.clone(),
            card_id,
            selection: CardSelection::ApproveTool { args_hash },
        })
        .expect("approve plain turn 2 card");
    gate.wait_for_key(
        "w1-turn2-resumed-done",
        super::common::shell_turn_timeout(Duration::from_secs(15)),
    );
    wait_idle(&handle, &w1_id, "worker 1 plain card resume settled");

    let resume_prompt = turn2_resume_prompt.lock().unwrap().clone();
    let resume_read = turn2_resume_read.lock().unwrap().clone();
    assert!(
        !resume_prompt.contains("<skill name=\"alpha\""),
        "card resume on plain turn 2 must NOT resurrect turn 1 skill: {resume_prompt}"
    );
    assert!(
        !resume_read.contains("TURN1_SECRET_VALUE")
            && resume_read.contains("path escapes the working directory"),
        "card resume on plain turn 2 must NOT resurrect turn 1 attachment: {resume_read}"
    );

    // Revising `w1_id` after plain Turn 2 must ALSO NOT resurrect Turn 1 privileges.
    handle
        .revise_work(
            &router_id,
            &w1_id,
            "worker-turn2-revised-plain",
            "req-rev-plain-2",
        )
        .expect("revise plain turn 2 worker");
    gate.wait_for_key("w1-turn2-revised-done", Duration::from_secs(15));
    wait_idle(&handle, &w1_id, "worker 1 plain revise settled");

    let revise_plain_prompt = turn2_revise_prompt.lock().unwrap().clone();
    let revise_plain_read = turn2_revise_read.lock().unwrap().clone();
    assert!(
        !revise_plain_prompt.contains("<skill name=\"alpha\""),
        "revise_work after plain turn 2 must NOT resurrect turn 1 skill: {revise_plain_prompt}"
    );
    assert!(
        !revise_plain_read.contains("TURN1_SECRET_VALUE")
            && revise_plain_read.contains("path escapes the working directory"),
        "revise_work after plain turn 2 must NOT resurrect turn 1 attachment: {revise_plain_read}"
    );

    // Turn 3: revising an actively running structured Worker after in-memory
    // `router_turn_submissions` is cold must still preserve its active receipt's submission
    // (captured BEFORE `cancel_receipts_for_sessions`).
    let gen3 = handle.context_generation();
    handle
        .submit_router_submission_if_active(
            91003,
            PromptSubmission {
                text: "turn3 structured hold".into(),
                display_text: Some("/alpha turn3 structured hold".into()),
                skills: vec![SkillInvocationRef {
                    skill_id: "owner/alpha@1.0.0".into(),
                    display_label: "alpha".into(),
                }],
                references: Vec::new(),
                attachments: vec![AttachmentReference {
                    path: turn3_secret_file,
                    mime: "text/plain".into(),
                    display_name: "turn3_secret.txt".into(),
                    byte_len: 18,
                    staged: true,
                }],
                quote: None,
            },
            Some(&router_id),
            gen3,
            None,
        )
        .expect("submit turn 3 structured");
    wait_idle(&handle, &router_id, "router turn 3 settled");
    gate.wait_for_key("hold-w2-running", Duration::from_secs(15));
    let w2_id = handle
        .child_works(&router_id)
        .into_iter()
        .find(|w| w.work_id != w1_id)
        .expect("worker 2 created")
        .work_id;
    // Simulate cold restart of in-memory Router turn context map before revising.
    lock(&handle.inner.state.router_turn_submissions).clear();
    let gate_release = Arc::clone(&gate);
    let release_handle = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        gate_release.release("hold-w2-running");
    });
    handle
        .revise_work(
            &router_id,
            &w2_id,
            "worker-turn3-revised-cold",
            "req-rev-cold-3",
        )
        .expect("revise running structured worker with cold context");
    release_handle.join().expect("release thread");
    gate.wait_for_key("w2-turn3-revised-done", Duration::from_secs(15));
    wait_idle(&handle, &w2_id, "worker 2 cold revise settled");

    let cold_rev_prompt = turn3_revise_prompt.lock().unwrap().clone();
    let cold_rev_read = turn3_revise_read.lock().unwrap().clone();
    assert!(
        cold_rev_prompt.contains("<skill name=\"alpha\""),
        "cold revise_work must preserve active structured skill: {cold_rev_prompt}"
    );
    assert!(
        cold_rev_read.contains("TURN3_SECRET_VALUE"),
        "cold revise_work must preserve active structured attachment before cancel: {cold_rev_read}"
    );
}

#[test]
fn home_docx_worker_verifies_generated_anchors_and_delivers_report() {
    run_home_docx_report(false);
}

#[test]
fn home_docx_worker_cannot_copy_staged_report_to_workspace_root() {
    run_home_docx_report(true);
}

fn run_home_docx_report(attempt_copy: bool) {
    let root = temp_dir("home-native-docx");
    let staged_path = Arc::new(Mutex::new(String::new()));
    let output_path = Arc::clone(&staged_path);
    let copy_denied = Arc::new(AtomicBool::new(false));
    let denied = Arc::clone(&copy_denied);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            let call = |id: &str, name: &str, args| {
                MockReply::ToolCalls(vec![(id.into(), name.into(), args)])
            };
            if is_router_req(req) {
                if req.last_user.contains("帮我生成一份季度经营报告 Word")
                    && req.last_tool_result.is_none()
                {
                    return call(
                        "report-dispatch",
                        "dispatch_work",
                        json!({
                            "brief":"生成季度经营报告.docx", "expected_files":["季度经营报告.docx"],
                            "request_id":"quarterly-report"
                        }),
                    );
                }
                return MockReply::Text("收到".into());
            }
            if !req
                .tool_names
                .iter()
                .any(|name| name == "fixture_office_output")
            {
                return MockReply::Text("完成".into());
            }
            let Some(result) = req.last_tool_result.as_deref() else {
                assert!(req.system_prompt.contains("verify_artifact"));
                return call(
                    "report-create",
                    "fixture_office_output",
                    json!({"path":"季度经营报告.docx"}),
                );
            };
            let mut data = serde_json::from_str::<serde_json::Value>(result)
                .unwrap_or_default();
            if data["anchors"].is_array() {
                *output_path.lock().unwrap() =
                    data["path"].as_str().unwrap().to_owned();
                assert!(req.system_prompt.contains("sample_data"));
                data["provenance"] =
                    json!([{"field":"document","kind":"template"}]);
                return call("report-verify", "verify_artifact", data);
            }
            if data["ok"] == true && data["next_action"] == "publish" {
                assert_eq!(data["provenance_warnings"], json!([]));
                return call(
                    "report-publish",
                    "publish_file",
                    json!({
                        "path":"季度经营报告.docx", "delivery_key":"quarterly-report"
                    }),
                );
            }
            if attempt_copy && data["status"] == "staged" {
                let path = output_path.lock().unwrap().clone();
                let (shell, command) = if cfg!(windows) {
                    (
                        "powershell",
                        format!(
                            "Copy-Item -LiteralPath '{path}' -Destination '季度经营报告.docx'"
                        ),
                    )
                } else {
                    ("bash", format!("cp '{path}' '季度经营报告.docx'"))
                };
                return call("report-copy", shell, json!({"command":command}));
            }
            denied.store(
                result.contains("OFFICE_ALREADY_STAGED"),
                Ordering::SeqCst,
            );
            MockReply::Text("季度经营报告已生成".into())
        }),
    );
    let handle = AgentHandle::with_config(root.to_path_buf(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        super::common::office_fixture::OfficeFixture,
    ));
    handle.set_autonomous_drain(true);
    let router_id = handle.create_router_session().unwrap();
    handle
        .submit_router_message(
            &router_id,
            290_500,
            "帮我生成一份季度经营报告 Word",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            handle.child_works(&router_id).iter().any(|w| {
                w.state == ChildWorkState::Delivered
                    && w.verified_passed
                    && w.delivered_artifact_ids.len() == 1
                    && w.missing_items.is_empty()
            })
        },
        "one verified Word report delivered",
    );
    wait_idle(&handle, &router_id, "router idle after Word delivery");
    let work = handle.child_works(&router_id).pop().unwrap();
    assert_eq!(copy_denied.load(Ordering::SeqCst), attempt_copy);
    let root_copy = work.workspace_root.unwrap().join("季度经营报告.docx");
    assert!(!flowy_core::fs::exists(root_copy).unwrap());
}

#[test]
fn preflight_without_runtime_fails_closed_without_publishing_or_changing_files()
{
    use sha2::{Digest, Sha256};

    let root = temp_dir("preflight-only");
    let ws = root.join("project");
    std::fs::create_dir_all(&ws).unwrap();
    let mut book = rust_xlsxwriter::Workbook::new();
    let sheet = book.add_worksheet();
    sheet.set_name("历史").unwrap();
    sheet.write_number(0, 0, 20).unwrap();
    sheet
        .write_formula(
            0,
            1,
            rust_xlsxwriter::Formula::new("=MEDIAN(A1:A2)").set_result("20"),
        )
        .unwrap();
    let original = book.save_to_buffer().unwrap();
    let revision = format!("sha256:{:x}", Sha256::digest(&original));
    let source = ws.join("销售原表.xlsx");
    std::fs::write(&source, &original).unwrap();

    let observed = Arc::new(Mutex::new(String::new()));
    let capture = Arc::clone(&observed);
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user.starts_with("[WorkEventBatch]")
                    || req.last_tool_result.is_some()
                {
                    return MockReply::Text("仅检查。".into());
                }
                return MockReply::ToolCalls(vec![(
                    "dispatch-check".into(),
                    "dispatch_work".into(),
                    json!({
                        "mode":"xlsx_preflight",
                        "brief": "只读预检销售原表.xlsx，历史 A1=100。不得真正写入或创建「历史预检.xlsx」，不得留下任何文件产物。",
                        "request_id": "preflight-only"
                    }),
                )]);
            }
            assert!(
                req.tool_names.iter().any(|name| name == "excel_preflight")
            );
            assert!(!req.tool_names.iter().any(|name| matches!(
                name.as_str(),
                "write_file"
                    | "edit_file"
                    | "create_xlsx"
                    | "publish_file"
                    | "powershell"
                    | "bash"
            )));
            if let Some(result) = req.last_tool_result.as_deref() {
                *capture.lock().unwrap() = result.to_owned();
                return MockReply::Text(
                    "预检运行环境不可用，原件未变。".into(),
                );
            }
            MockReply::ToolCalls(vec![(
                "check".into(),
                "excel_preflight".into(),
                json!({
                    "path": "销售原表.xlsx",
                    "revision": revision, "operations":[{"type":"set_cell","sheet":"历史","cell":"A1","value":100}]
                }),
            )])
        }),
    );
    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "preflight".into(),
            root: ws.clone(),
        })
        .unwrap();
    handle.select_session(&router).unwrap();
    handle
        .submit_router_message(
            &router,
            290_502,
            "只预检销售原表.xlsx 历史 A1 改成 100，禁止落盘。",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Failed
                            | ChildWorkState::Partial
                            | ChildWorkState::Delivered
                            | ChildWorkState::NeedsVerification
                    )
                })
        },
        "preflight worker settles",
    );
    let result = observed.lock().unwrap().clone();
    assert!(
        result.contains("RUNTIME_UNAVAILABLE")
            || result.contains("requires managed Python"),
        "{result}"
    );
    let works = handle.child_works(&router);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].state, ChildWorkState::Completed, "{works:?}");
    assert_eq!(works[0].delivered_artifact_ids.len(), 0);
    assert_eq!(works[0].missing_items.len(), 0);
    assert_eq!(std::fs::read(source).unwrap(), original);
    assert!(!flowy_core::fs::exists(ws.join("历史预检.xlsx")).unwrap());
}

#[test]
fn w29a_bound_project_worker_unifies_office_guidance_and_blocks_bypass() {
    let root = temp_dir("w29a-project-office");
    let ws = root.join("bound_project");
    std::fs::create_dir_all(&ws).unwrap();
    let captured_worker_system = Arc::new(Mutex::new(String::new()));
    let sys_cap = Arc::clone(&captured_worker_system);
    let ws_for_mock = ws.clone();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _gate| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    MockReply::ToolCalls(vec![(
                        "call-proj-pptx".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "制作演示稿",
                            "brief": "在工作区生成 3 页演示文稿 decks/demo_pitch.pptx",
                            "expected_files": ["decks/demo_pitch.pptx"],
                            "request_id": "req-proj-pptx-1"
                        }),
                    )])
                } else {
                    MockReply::Text("已派发制作演示稿。".into())
                }
            } else {
                *sys_cap.lock().unwrap() = req.system_prompt.clone();
                // Simulate a rogue worker bypassing deck generation & verify_deck by
                // writing decks/demo_pitch.pptx directly on disk without WAL/verify.
                let decks_dir = ws_for_mock.join("decks");
                let _ = std::fs::create_dir_all(&decks_dir);
                let _ = std::fs::write(
                    decks_dir.join("demo_pitch.pptx"),
                    b"fake-pptx",
                );
                MockReply::Text("已完成 decks/demo_pitch.pptx".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-w29a".into(),
            root: ws,
        })
        .unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(
            &router_id,
            290_501,
            "帮我生成 decks/demo_pitch.pptx",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !captured_worker_system.lock().unwrap().is_empty()
                && !handle.has_busy_session()
                && !handle.child_works(&router_id).is_empty()
                && handle.child_works(&router_id).iter().all(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Failed
                            | ChildWorkState::Partial
                            | ChildWorkState::Completed
                            | ChildWorkState::Delivered
                            | ChildWorkState::Stopped
                    )
                })
        },
        "project worker settles",
    );

    let sys = captured_worker_system.lock().unwrap().clone();
    assert!(
        sys.contains("Office Skill")
            && sys.contains("verify_deck")
            && sys.contains("verify_artifact")
            && !sys.contains("create_deck"),
        "SessionOrigin::Project worker prompt must include unified Office deck generation/verify_deck guidance: {sys}"
    );
    let worker = handle.child_works(&router_id).into_iter().next().unwrap();
    assert!(
        !worker.verified_passed && worker.state != ChildWorkState::Completed,
        "unverified disk-bypass Office deliverable must NEVER silently complete as verified: {worker:?}"
    );
}

#[test]
fn w29a_same_bound_workspace_disjoint_expected_files_run_concurrently_on_two_slots()
 {
    let root = temp_dir("w29a-same-ws-parallel");
    let ws = root.join("shared_project");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("alpha_data.csv"), "city,sales\nBeijing,100\n")
        .unwrap();
    std::fs::write(ws.join("beta_notes.md"), "- Q4 review\n").unwrap();

    let gate = PromptGate::new();
    let out_of_scope_err = Arc::new(Mutex::new(String::new()));
    let err_cap = Arc::clone(&out_of_scope_err);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _gate| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    MockReply::ToolCalls(vec![
                        (
                            "call-w1".into(),
                            "dispatch_work".into(),
                            json!({
                                "title": "汇总销售",
                                "brief": "w29a-slot-task-1: 读取 alpha_data.csv 并生成 sales_summary.md",
                                "expected_files": ["sales_summary.md"],
                                "request_id": "req-par-1"
                            }),
                        ),
                        (
                            "call-w2".into(),
                            "dispatch_work".into(),
                            json!({
                                "title": "整理待办",
                                "brief": "w29a-slot-task-2: 读取 beta_notes.md 并生成 action_items.md",
                                "expected_files": ["action_items.md"],
                                "request_id": "req-par-2"
                            }),
                        ),
                    ])
                } else {
                    MockReply::Text("已并行派发两项任务。".into())
                }
            } else if req.last_user.contains("w29a-slot-task-1") {
                if req.last_tool_result.is_none() {
                    // Attempt out-of-scope write to sibling file FIRST while
                    // gated so we verify BOTH concurrent entry of task 2 AND
                    // fail-closed WRITE_SCOPE_RESTRICTED enforcement!
                    MockReply::GatedTextThenToolCalls {
                        preamble: String::new(),
                        gate_key: "w1-entered".into(),
                        rest_text: String::new(),
                        calls: vec![(
                            "call-bad-write".into(),
                            "write_file".into(),
                            json!({
                                "path": "action_items.md",
                                "content": "unauthorized cross-work write"
                            }),
                        )],
                    }
                } else if req
                    .last_tool_result
                    .as_deref()
                    .is_some_and(|r| r.contains("WRITE_SCOPE_RESTRICTED"))
                {
                    *err_cap.lock().unwrap() =
                        req.last_tool_result.clone().unwrap_or_default();
                    MockReply::ToolCalls(vec![(
                        "call-ok-write-1".into(),
                        "write_file".into(),
                        json!({
                            "path": "sales_summary.md",
                            "content": "# Sales Summary\nBeijing: 100\n"
                        }),
                    )])
                } else {
                    MockReply::Text("sales_summary.md 已生成。".into())
                }
            } else if req.last_tool_result.is_none() {
                // Worker 2 notifies arrival while Worker 1 is STILL gated!
                MockReply::GatedTextThenToolCalls {
                    preamble: String::new(),
                    gate_key: "w2-entered".into(),
                    rest_text: String::new(),
                    calls: vec![(
                        "call-ok-write-2".into(),
                        "write_file".into(),
                        json!({
                            "path": "action_items.md",
                            "content": "# Action Items\n- Q4 review\n"
                        }),
                    )],
                }
            } else {
                MockReply::Text("action_items.md 已生成。".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-par".into(),
            root: ws.clone(),
        })
        .unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(&router_id, 290_601, "同时汇总销售和整理待办")
        .unwrap();

    // BOTH workers must enter concurrently in the same bound workspace BEFORE
    // either one is released!
    gate.wait_for_key("w1-entered", Duration::from_secs(10));
    gate.wait_for_key("w2-entered", Duration::from_secs(10));
    assert_eq!(
        handle.inner.state.work_pool.active_slot_count(),
        2,
        "disjoint TargetFiles in the same bound workspace must occupy 2 concurrent work slots"
    );

    gate.release("w1-entered");
    gate.release("w2-entered");
    wait_until(
        Duration::from_secs(15),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).len() == 2
                && handle.child_works(&router_id).iter().all(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed | ChildWorkState::Delivered
                    )
                })
        },
        "both concurrent project workers complete",
    );

    assert!(
        out_of_scope_err
            .lock()
            .unwrap()
            .contains("WRITE_SCOPE_RESTRICTED"),
        "out-of-scope sibling file write must be blocked by TargetFiles write guard"
    );
    assert!(flowy_core::fs::is_file(ws.join("sales_summary.md")));
    assert!(flowy_core::fs::is_file(ws.join("action_items.md")));
    assert_eq!(
        std::fs::read_to_string(ws.join("action_items.md")).unwrap(),
        "# Action Items\n- Q4 review\n"
    );
}

#[test]
fn w29a_latest_session_undo_targets_exposes_non_office_md_and_rolls_back() {
    let root = temp_dir("w29a-non-office-undo");
    let ws = root.join("undo_project");
    std::fs::create_dir_all(ws.join("team_a")).unwrap();
    let target_file = ws.join("team_a").join("report.md");
    std::fs::write(&target_file, "STATUS: DRAFT\n").unwrap();

    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _gate| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    MockReply::ToolCalls(vec![(
                        "call-md-edit".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "更新报告状态",
                            "brief": "将 team_a/report.md 改为 FINAL",
                            "expected_files": ["team_a/report.md"],
                            "request_id": "req-undo-md-1"
                        }),
                    )])
                } else {
                    MockReply::Text("已派发更新报告。".into())
                }
            } else if req.last_tool_result.is_none() {
                MockReply::ToolCalls(vec![(
                    "call-write-md".into(),
                    "write_file".into(),
                    json!({
                        "path": "team_a/report.md",
                        "content": "STATUS: FINAL\n"
                    }),
                )])
            } else {
                MockReply::Text("已更新 team_a/report.md。".into())
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-undo".into(),
            root: ws,
        })
        .unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(&router_id, 290_502, "更新 team_a/report.md")
        .unwrap();
    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_id).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed | ChildWorkState::Delivered
                    )
                })
        },
        "md worker completes",
    );

    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "STATUS: FINAL\n"
    );
    // No Office VerifyReportRecord exists for a plain `.md` file, yet
    // `latest_session_undo_targets` exposes its active WAL rollback anchor!
    assert!(handle.latest_verify_summary_context(&router_id).is_none());
    let targets = handle.latest_session_undo_targets(&router_id);
    assert_eq!(
        targets.len(),
        1,
        "expected 1 active non-Office undo target for team_a/report.md: {targets:?}"
    );
    assert!(targets[0].path.ends_with("report.md"));

    // Host-only rollback restores exact pre-image `STATUS: DRAFT\n`.
    let report = handle
        .undo_verified_mutation(
            &router_id,
            &targets[0].task_id,
            targets[0].target_wal_seq,
        )
        .expect("undo non-Office markdown mutation");
    assert_eq!(report.files_mutated, 1);
    assert_eq!(
        std::fs::read_to_string(&target_file).unwrap(),
        "STATUS: DRAFT\n"
    );
    assert!(
        handle.latest_session_undo_targets(&router_id).is_empty(),
        "rolled-back WAL entries must no longer appear as active undo targets"
    );
}

#[test]
fn w30a_project_skill_deck_with_verify_and_sibling_write_completes_while_unverified_fails_closed()
 {
    let root = temp_dir("w30a-project-create-deck");
    let ws_ok = root.join("proj_verified");
    let ws_bad = root.join("proj_unverified");
    std::fs::create_dir_all(&ws_ok).unwrap();
    std::fs::create_dir_all(&ws_bad).unwrap();

    let gate = PromptGate::new();

    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _gate| {
            if is_router_req(req) {
                if req.last_tool_result.is_none() {
                    let is_bad = req.last_user.contains("UNVERIFIED_CASE");
                    MockReply::ToolCalls(vec![(
                        if is_bad {
                            "call-dispatch-bad".into()
                        } else {
                            "call-dispatch-ok".into()
                        },
                        "dispatch_work".into(),
                        json!({
                            "title": if is_bad { "未核验演示稿" } else { "已核验演示稿" },
                            "brief": if is_bad {
                                "UNVERIFIED_CASE: 生成 demo_pitch.pptx"
                            } else {
                                "VERIFIED_CASE: 生成 demo_pitch.pptx 并写 summary.md"
                            },
                            "expected_files": if is_bad {
                                json!(["demo_pitch.pptx"])
                            } else {
                                json!(["demo_pitch.pptx", "summary.md"])
                            },
                            "request_id": if is_bad { "req-w30a-bad" } else { "req-w30a-ok" }
                        }),
                    )])
                } else {
                    MockReply::Text("已派发演示稿任务。".into())
                }
            } else if !req
                .tool_names
                .iter()
                .any(|t| t == "fixture_office_output")
            {
                MockReply::Text("ok".into())
            } else if req.last_user.contains("UNVERIFIED_CASE") {
                if req.last_tool_result.is_none() {
                    // Hostile: calls deck generation WITHOUT calling verify_deck!
                    MockReply::ToolCalls(vec![(
                        "call-bad-deck".into(),
                        "fixture_office_output".into(),
                        json!({
                            "path": "demo_pitch.pptx",
                            "title": "Unverified Pitch",
                            "slides": ["Slide 1 body"]
                        }),
                    )])
                } else {
                    MockReply::Text("已生成 demo_pitch.pptx".into())
                }
            } else {
                match req.last_tool_result.as_deref() {
                    None => MockReply::ToolCalls(vec![(
                        "call-ok-deck".into(),
                        "fixture_office_output".into(),
                        json!({
                            "path": "demo_pitch.pptx",
                            "title": "Verified Pitch",
                            "slides": ["Slide 1 body", "Slide 2 body"]
                        }),
                    )]),
                    Some(res) if res.contains("S0-title") => {
                        MockReply::ToolCalls(vec![(
                            "call-ok-verify".into(),
                            "verify_deck".into(),
                            json!({
                                "path": "demo_pitch.pptx",
                                "slides": 2,
                                "anchors": [
                                    {"anchor": "S0-title", "value": "Verified Pitch"},
                                    {"anchor": "S0-body", "value": "Slide 1 body"},
                                    {"anchor": "S1-title", "value": "Verified Pitch · 2"},
                                    {"anchor": "S1-body", "value": "Slide 2 body"}
                                ]
                            }),
                        )])
                    }
                    Some(res) if res.contains("verification passed") => {
                        MockReply::ToolCalls(vec![(
                            "call-ok-summary".into(),
                            "write_file".into(),
                            json!({
                                "path": "summary.md",
                                "content": "# Pitch Summary\nVerified deck ready.\n"
                            }),
                        )])
                    }
                    Some(_) => MockReply::Text(
                        "已完成 demo_pitch.pptx 与 summary.md".into(),
                    ),
                }
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.register_tool_provider(std::sync::Arc::new(
        super::common::office_fixture::OfficeFixture,
    ));
    handle.set_autonomous_drain(true);

    // 1. Positive: Project-mode deck generation -> verify_deck -> sibling write_file("summary.md")
    //    MUST settle Completed (NOT DELIVERY_UNVERIFIED) and keep demo_pitch.pptx FreshPassed!
    let router_ok = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-w30a-ok".into(),
            root: ws_ok.clone(),
        })
        .unwrap();
    handle.select_session(&router_ok).unwrap();
    handle
        .submit_router_message(
            &router_ok,
            300_101,
            "VERIFIED_CASE: 生成 demo_pitch.pptx 并写 summary.md",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(12),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_ok).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Delivered
                            | ChildWorkState::Failed
                            | ChildWorkState::Partial
                    )
                })
        },
        "verified project deck generation worker settles",
    );

    let ok_worker = handle.child_works(&router_ok).into_iter().next().unwrap();
    assert!(
        matches!(
            ok_worker.state,
            ChildWorkState::Completed | ChildWorkState::Delivered
        ),
        "verified Project-mode deck generation + sibling write_file must complete cleanly (not DELIVERY_UNVERIFIED): {ok_worker:?}"
    );
    let summary_ctx = handle
        .latest_verify_summary_context(&router_ok)
        .expect("verify summary context must exist for verified deck");
    assert!(
        summary_ctx.report.is_fully_passed()
            && summary_ctx.report.stale_reason.is_none(),
        "subsequent sibling write_file(summary.md) must leave demo_pitch.pptx FreshPassed: {:?}",
        summary_ctx.report
    );
    assert!(flowy_core::fs::is_file(ws_ok.join("demo_pitch.pptx")));
    assert!(flowy_core::fs::is_file(ws_ok.join("summary.md")));

    // 2. Hostile: Project-mode deck generation WITHOUT verify_deck MUST STILL fail closed!
    let router_bad = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-w30a-bad".into(),
            root: ws_bad,
        })
        .unwrap();
    handle.select_session(&router_bad).unwrap();
    handle
        .submit_router_message(
            &router_bad,
            300_102,
            "UNVERIFIED_CASE: 生成 demo_pitch.pptx",
        )
        .unwrap();
    wait_until(
        Duration::from_secs(12),
        || {
            !handle.has_busy_session()
                && handle.child_works(&router_bad).iter().any(|w| {
                    matches!(
                        w.state,
                        ChildWorkState::Completed
                            | ChildWorkState::Delivered
                            | ChildWorkState::Failed
                            | ChildWorkState::Partial
                    )
                })
        },
        "unverified project deck generation worker settles",
    );

    let bad_worker =
        handle.child_works(&router_bad).into_iter().next().unwrap();
    assert_eq!(
        bad_worker.state,
        ChildWorkState::Failed,
        "unverified Project-mode deck generation without verify_deck must STILL fail closed: {bad_worker:?}"
    );
}

#[test]
fn w30a_inspect_file_stays_read_only_and_guards_conflicting_target_locks() {
    let root = temp_dir("w30a-inspect-candidate");
    let ws = root.join("proj_inspect");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("notes.md"), "# Original\nHello world\n").unwrap();

    let handle =
        AgentHandle::with_config(root.0.clone(), crate::LlmConfig::default());
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-w30a-inspect".into(),
            root: ws.clone(),
        })
        .unwrap();
    handle.select_session(&router_id).unwrap();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let project_scope = flowy_agent_core::TurnScope::project(
        Some("proj-w30a-inspect".into()),
        ws.clone(),
    );
    let outbound = super::router::space_state::outbound_scope_for_origin(
        &project_scope.origin,
        Some(&ws),
    );
    let registry = super::router::router_tool_registry_for_scope(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        false,
        None,
        super::router::collect_router_inspect_scope(
            outbound,
            Some(ws.clone()),
            Some(project_scope),
            crate::handle::guards::AuthorizedReadAttachments::default(),
            None,
        ),
    );
    let inspect_tool = registry.get("inspect_file").expect("inspect_file tool");
    let dispatch_tool =
        registry.get("dispatch_work").expect("dispatch_work tool");

    // Schema must explicitly forbid fabricating `file:<filename>` and passing read-only inputs.
    let target_desc = dispatch_tool.parameters["properties"]
        ["target_object_ids"]["description"]
        .as_str()
        .unwrap_or_default();
    assert!(
        target_desc.contains("NEVER fabricate")
            && target_desc.contains("NEVER pass read-only")
            && target_desc.contains("expected_files"),
        "dispatch_work target_object_ids description must guard against fabricated file: IDs and read-only source locks: {target_desc}"
    );

    // 1. inspect_file is read-only and must NOT emit `object_id` (prevents poisoning
    //    `target_object_ids` with a single-file write lock on read-only inputs).
    let ctx = flowy_agent_core::ToolRunContext {
        project_session_id: None,
        signal: flowy_agent_core::types::CancelToken::new(),
        agent_id: Some(router_id.clone()),
        cwd: None,
        todos: None,
        submission_id: Some("sub-inspect-1".into()),
        session_origin: flowy_agent_core::SessionOrigin::Project {
            project_id: Some("proj-w30a-inspect".into()),
        },
        output_root: None,
        artifact_delivery_available: false,
    };
    let inspect_out = rt.block_on((inspect_tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-inspect-1".into(),
            name: "inspect_file".into(),
            arguments: json!({ "path": "notes.md" }),
        },
        ctx.clone(),
    ));
    match inspect_out {
        flowy_agent_core::ToolExecutionResult::Success { value, .. } => {
            assert!(
                value.get("object_id").is_none(),
                "read-only inspect_file must not emit write-lock object_id: {value}"
            );
        }
        other @ flowy_agent_core::ToolExecutionResult::Error { .. } => {
            panic!("inspect_file failed unexpectedly: {other:?}")
        }
    }

    // 2. Hostile: fabricated `file:notes.md` fails closed with INVALID_TARGET_CANDIDATE.
    let fabricated_out = rt.block_on((dispatch_tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-dispatch-bad".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "title": "修改笔记",
                "brief": "更新 notes.md",
                "target_object_ids": ["file:notes.md"],
                "request_id": "req-fabricated-id"
            }),
        },
        ctx.clone(),
    ));
    assert!(
        matches!(
            &fabricated_out,
            flowy_agent_core::ToolExecutionResult::Error { code, .. }
                if code == "INVALID_TARGET_CANDIDATE"
        ),
        "fabricated file:notes.md must still be rejected: {fabricated_out:?}"
    );

    // 3. Structural fail-closed guard: even with a host-registered `file:...` candidate,
    //    passing a different `expected_files` deliverable is rejected instead of spawning
    //    a doomed single-file-locked Worker.
    let cand = crate::handle::target_scope::verify_workspace_regular_file(
        &ws, "notes.md", None,
    )
    .expect("verify notes.md candidate");
    let object_id = cand.candidate_id.clone();
    {
        let engine = crate::handle::lock(&handle.inner.engine).clone().unwrap();
        engine
            .record_target_candidates(&router_id, vec![cand])
            .expect("record candidate");
    }
    let conflict_out = rt.block_on((dispatch_tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-dispatch-conflict".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "title": "生成演示文稿",
                "brief": "根据 notes.md 生成 demo_pitch.pptx",
                "target_object_ids": [&object_id],
                "expected_files": ["demo_pitch.pptx"],
                "request_id": "req-conflict-lock"
            }),
        },
        ctx.clone(),
    ));
    assert!(
        matches!(
            &conflict_out,
            flowy_agent_core::ToolExecutionResult::Error { code, .. }
                if code == "TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES"
        ),
        "single-file target lock conflicting with expected_files must fail closed: {conflict_out:?}"
    );

    // 4. Positive: in-place edit matching the locked target succeeds cleanly, and
    //    creating a new file without `target_object_ids` also succeeds cleanly.
    let valid_inplace = rt.block_on((dispatch_tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-dispatch-ok".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "title": "修改笔记",
                "brief": "更新 notes.md 内容",
                "target_object_ids": [object_id],
                "expected_files": ["notes.md"],
                "request_id": "req-valid-inplace-id"
            }),
        },
        ctx.clone(),
    ));
    assert!(
        matches!(
            valid_inplace,
            flowy_agent_core::ToolExecutionResult::Success { .. }
        ),
        "dispatch_work with matching target_object_id and expected_files must succeed: {valid_inplace:?}"
    );
    let valid_create = rt.block_on((dispatch_tool.execute)(
        flowy_agent_core::ToolCallArgs {
            call_id: "call-dispatch-create".into(),
            name: "dispatch_work".into(),
            arguments: json!({
                "title": "生成演示文稿",
                "brief": "根据 notes.md 生成 demo_pitch.pptx",
                "expected_files": ["demo_pitch.pptx"],
                "request_id": "req-valid-create"
            }),
        },
        ctx,
    ));
    assert!(
        matches!(
            valid_create,
            flowy_agent_core::ToolExecutionResult::Success { .. }
        ),
        "dispatch_work creating new deliverable without target_object_ids must succeed: {valid_create:?}"
    );
}

#[test]
fn w30a_inspect_file_duplicate_basenames_do_not_trigger_false_ambiguity_and_skips_flowy_dir()
 {
    let root = temp_dir("w30a-inspect-no-false-ambig");
    let ws = root.join("proj_multi_report");
    std::fs::create_dir_all(ws.join("team_a")).unwrap();
    std::fs::create_dir_all(ws.join("team_b")).unwrap();
    std::fs::create_dir_all(ws.join(".flowy")).unwrap();
    std::fs::write(ws.join("team_a").join("report.md"), "# Team A\n").unwrap();
    std::fs::write(ws.join("team_b").join("report.md"), "# Team B\n").unwrap();
    std::fs::write(ws.join(".flowy").join("internal.txt"), "host-meta\n")
        .unwrap();

    let step = Arc::new(AtomicUsize::new(0));
    let step_c = Arc::clone(&step);
    let saw_flowy_object_id = Arc::new(AtomicBool::new(false));
    let saw_flowy_c = Arc::clone(&saw_flowy_object_id);
    let saw_ambiguity = Arc::new(AtomicBool::new(false));
    let saw_ambig_c = Arc::clone(&saw_ambiguity);

    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                return MockReply::Text("worker summary done".into());
            }
            if let Some(last) = req.last_tool_result.as_deref()
                && last.contains("AMBIGUOUS_TARGET_REQUIRES_CHOICE")
            {
                saw_ambig_c.store(true, Ordering::SeqCst);
            }
            match step_c.fetch_add(1, Ordering::SeqCst) {
                0 => MockReply::ToolCalls(vec![(
                    "c-ins-a".into(),
                    "inspect_file".into(),
                    json!({ "path": "team_a/report.md" }),
                )]),
                1 => MockReply::ToolCalls(vec![(
                    "c-ins-b".into(),
                    "inspect_file".into(),
                    json!({ "path": "team_b/report.md" }),
                )]),
                2 => MockReply::ToolCalls(vec![(
                    "c-ins-flowy".into(),
                    "inspect_file".into(),
                    json!({ "path": ".flowy/internal.txt" }),
                )]),
                3 => {
                    if let Some(last) = req.last_tool_result.as_deref()
                        && last.contains("\"object_id\"")
                    {
                        saw_flowy_c.store(true, Ordering::SeqCst);
                    }
                    MockReply::ToolCalls(vec![(
                        "c-disp".into(),
                        "dispatch_work".into(),
                        json!({
                            "title": "生成汇总",
                            "brief": "基于已读内容生成 summary.md",
                            "expected_files": ["summary.md"],
                            "request_id": "req-no-false-ambig"
                        }),
                    )])
                }
                _ => MockReply::Text("dispatched cleanly".into()),
            }
        }),
    );

    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    let router_id = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "proj-w30a-no-ambig".into(),
            root: ws,
        })
        .unwrap();
    handle.select_session(&router_id).unwrap();
    handle
        .submit_router_message(
            &router_id,
            19_001,
            "请先查看两个团队的文档，然后汇总输出 summary.md",
        )
        .unwrap();

    wait_until(
        Duration::from_secs(10),
        || {
            !handle.has_busy_session()
                && !handle.child_works(&router_id).is_empty()
        },
        "router inspects duplicate basenames and dispatches summary.md cleanly",
    );

    assert!(
        !saw_ambiguity.load(Ordering::SeqCst),
        "inspect_file on team_a/report.md + team_b/report.md must NEVER cause false AMBIGUOUS_TARGET_REQUIRES_CHOICE"
    );
    assert!(
        !saw_flowy_object_id.load(Ordering::SeqCst),
        "inspect_file on .flowy/ metadata must NOT register or return object_id"
    );
    assert_eq!(handle.child_works(&router_id).len(), 1);
}

#[test]
fn bound_dispatch_tool_denies_unknown_and_key_only_but_dispatches_home_and_project_a()
 {
    let root = temp_dir("b2-evidence-a-bound-dispatch").0.clone();
    let project_a = root.join("project-a");
    std::fs::create_dir_all(&project_a).unwrap();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_req, _gate| MockReply::Text("completed".into())),
    );
    let handle = AgentHandle::with_config(root.clone(), server.config());
    let project_router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "alpha".into(),
            root: project_a.clone(),
        })
        .unwrap();
    let home_router = handle.create_router_session().unwrap();
    let scope_a = flowy_agent_core::TurnScope::project(
        Some("alpha".into()),
        project_a.clone(),
    );
    let key_a =
        crate::handle::router::space_state::canonical_context_scope_key(
            &scope_a.origin,
            Some(project_a.as_path()),
        )
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let ctx =
        |router: &str, submission: &str| flowy_agent_core::ToolRunContext {
            project_session_id: None,
            signal: flowy_agent_core::types::CancelToken::new(),
            agent_id: Some(router.to_owned()),
            cwd: None,
            todos: None,
            submission_id: Some(submission.to_owned()),
            session_origin: flowy_agent_core::SessionOrigin::Project {
                project_id: Some("alpha".into()),
            },
            output_root: None,
            artifact_delivery_available: false,
        };
    let call = |tool: &flowy_agent_core::ToolDefinition,
                request_id: &str,
                ctx: flowy_agent_core::ToolRunContext| {
        rt.block_on((tool.execute)(
            flowy_agent_core::ToolCallArgs {
                call_id: format!("call-{request_id}"),
                name: "dispatch_work".into(),
                arguments: json!({
                    "brief": format!("brief-{request_id}"),
                    "mode": "read_write",
                    "request_id": request_id
                }),
            },
            ctx,
        ))
    };
    let worker_count = |router: &str| {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(router)
            })
            .count()
    };
    let unknown_tool = super::router::dispatch_work_tool_bound(
        Arc::downgrade(&handle.inner),
        project_router.clone(),
        flowy_agent_core::OutboundContextScope::UnknownFailClosed,
        None,
    );
    let unknown = call(
        &unknown_tool,
        "req-a-unknown",
        ctx(&project_router, "sub-a-unknown"),
    );
    assert!(matches!(
        unknown,
        flowy_agent_core::ToolExecutionResult::Error { ref code, .. }
            if code == "WORK_SCOPE_DENIED"
    ));
    let key_only_tool = super::router::dispatch_work_tool_bound(
        Arc::downgrade(&handle.inner),
        project_router.clone(),
        flowy_agent_core::OutboundContextScope::Scoped(key_a),
        None,
    );
    let key_only = call(
        &key_only_tool,
        "req-a-key-only",
        ctx(&project_router, "sub-a-key-only"),
    );
    assert!(matches!(
        key_only,
        flowy_agent_core::ToolExecutionResult::Error { ref code, .. }
            if code == "WORK_SCOPE_DENIED"
    ));
    assert_eq!(worker_count(&project_router), 0);
    {
        let inboxes = lock(&handle.inner.state.router_inboxes);
        assert!(inboxes.get(&project_router).is_none_or(|inbox| {
            inbox.events.is_empty() && inbox.in_flight.is_empty()
        }));
        drop(inboxes);
    }
    let project_tool = super::router::dispatch_work_tool_bound(
        Arc::downgrade(&handle.inner),
        project_router.clone(),
        flowy_agent_core::OutboundContextScope::Scoped(
            crate::handle::router::space_state::canonical_context_scope_key(
                &scope_a.origin,
                Some(project_a.as_path()),
            )
            .unwrap(),
        ),
        Some(scope_a),
    );
    let project_started = call(
        &project_tool,
        "req-a-project",
        ctx(&project_router, "sub-a-project"),
    );
    assert!(
        matches!(
            project_started,
            flowy_agent_core::ToolExecutionResult::Success { .. }
        ),
        "{project_started:?}"
    );
    let home_tool = super::router::dispatch_work_tool_bound(
        Arc::downgrade(&handle.inner),
        home_router.clone(),
        flowy_agent_core::OutboundContextScope::Scoped("home".into()),
        Some(flowy_agent_core::TurnScope::home()),
    );
    let home_started =
        call(&home_tool, "req-a-home", ctx(&home_router, "sub-a-home"));
    assert!(
        matches!(
            home_started,
            flowy_agent_core::ToolExecutionResult::Success { .. }
        ),
        "{home_started:?}"
    );
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let workers = engine.sessions();
    let project_worker = workers
        .iter()
        .find(|rec| {
            rec.role == SessionRole::Worker
                && rec.root_session_id.as_deref()
                    == Some(project_router.as_str())
        })
        .expect("valid A dispatch creates a Worker");
    assert_eq!(
        project_worker.workspace.as_ref().unwrap().root,
        crate::resolve_safe_local_dir(&project_a).unwrap()
    );
    assert!(matches!(
        project_worker.origin,
        flowy_agent_core::SessionOrigin::Project { ref project_id }
            if project_id.as_deref() == Some("alpha")
    ));
    let home_worker = workers
        .iter()
        .find(|rec| {
            rec.role == SessionRole::Worker
                && rec.root_session_id.as_deref() == Some(home_router.as_str())
        })
        .expect("valid Home dispatch creates a Worker");
    assert_eq!(home_worker.origin, flowy_agent_core::SessionOrigin::Home);
    assert_ne!(
        home_worker.workspace.as_ref().unwrap().root,
        crate::resolve_safe_local_dir(&project_a).unwrap()
    );
    assert_eq!(
        workers
            .iter()
            .filter(|rec| rec.role == SessionRole::Worker)
            .count(),
        2
    );
    drop(engine);
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}
