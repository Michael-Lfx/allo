//! Public conclusions must reflect missing receipts even when the prose claims success.
use super::{render_origin_group_text, render_question_result_text};
use crate::handle::chat_projection::{
    QuestionStatusInput, build_question_turn_status,
};
use crate::handle::*;
use flowy_agent_core::{
    QuestionResultRecord, RequiredDeliverable, WorkContract,
};

const ROUTER: &str = "r-report";
const WORK: &str = "w-report";
const QUESTION: &str = "submission-00000000000000000000000000000001";
const SUB: &str = "submission-00000000000000000000000000000002";
const FILE: &str = "report.csv";
const WARNING: &str = "缺项：report.csv";

fn result(body: &str) -> QuestionResultRecord {
    QuestionResultRecord {
        body: body.into(),
        missing_items: vec![FILE.into()],
        ..Default::default()
    }
}

#[test]
fn file_mentions_do_not_hide_missing_receipts() {
    let mut titled = result("Delivered the file.");
    titled.worker_title = "Deliver report.csv.".into();
    assert_eq!(
        render_question_result_text(&titled),
        format!("**Deliver report.csv.**\n\nDelivered the file.\n\n{WARNING}")
    );
    for body in [
        "Delivered report.csv.",
        "Delivered the file.",
        "report.csv",
        "已交付 report.csv。",
        "已交付 report.csv，缺项：detail.csv",
        "Missing: old-report.csv",
        "缺项：report.csv.bak",
    ] {
        let record = result(body);
        let peer = result("A second work");
        for rendered in [
            render_question_result_text(&record),
            render_origin_group_text(body, &[&record, &peer]),
        ] {
            assert_eq!(rendered, format!("{body}\n\n{WARNING}"));
        }
    }
}

#[test]
fn explicit_missing_items_are_reported_once_per_file() {
    for body in [
        "缺项：report.csv",
        "缺项: report.csv。",
        "Missing: report.csv.",
        "数据不足（未获取到：report.csv）",
    ] {
        let record = result(body);
        assert_eq!(render_question_result_text(&record), body);
        assert_eq!(render_origin_group_text(body, &[&record]), body);
    }

    let mut mixed = result("缺项：detail.csv\n已交付 report.csv。");
    mixed
        .missing_items
        .extend(["detail.csv".into(), FILE.into()]);
    assert_eq!(
        render_question_result_text(&mixed),
        format!("{}\n\n{WARNING}", mixed.body)
    );
}

fn message(id: &str, role: Role, text: &str) -> Message {
    Message {
        id: id.into(),
        role,
        content: vec![ContentBlock::text(text)],
        source: if role == Role::User {
            MessageSource::User
        } else {
            MessageSource::Model {
                provider: "offline".into(),
                model: "history".into(),
            }
        },
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn open(root: &Path) -> AgentHandle {
    let handle =
        AgentHandle::with_config(root.to_path_buf(), LlmConfig::default());
    handle.select_session(ROUTER).unwrap();
    handle
}

fn settle(root: &Path, claim: &str, missing: &[&str]) -> AgentHandle {
    let handle = settle_report(
        root,
        claim,
        missing,
        RequiredDeliverable {
            filename: Some(FILE.into()),
            extension: "csv".into(),
        },
    );
    assert_eq!(
        handle.work_status(SUB).unwrap().outcome,
        Some(SubmissionOutcome::Partial {
            missing: vec![FILE.into()]
        })
    );
    handle
}

fn settle_report(
    root: &Path,
    claim: &str,
    missing: &[&str],
    required: RequiredDeliverable,
) -> AgentHandle {
    let prompt = if required.filename.is_some() {
        "Deliver report.csv."
    } else {
        "Deliver a CSV file."
    };
    let workspace = root.join("sessions/workspaces").join(WORK);
    std::fs::create_dir_all(&workspace).unwrap();
    let router = SessionRecord {
        id: ROUTER.into(),
        title: "Review".into(),
        role: SessionRole::Router,
        messages: vec![message(QUESTION, Role::User, prompt)],
        ..Default::default()
    };
    let worker = SessionRecord {
        title: "Data export".into(),
        titled: true,
        id: WORK.into(),
        role: SessionRole::Worker,
        origin: SessionOrigin::Home,
        workspace: Some(SessionWorkspace { root: workspace }),
        root_session_id: Some(ROUTER.into()),
        status: TurnState::Completed,
        active_task_version: Some(1),
        messages: vec![
            message(SUB, Role::User, prompt),
            message("answer", Role::Assistant, claim),
        ],
        work_contract: Some(WorkContract {
            revision: 1,
            required_items: vec![required],
            ..Default::default()
        }),
        submission_revisions: BTreeMap::from([(SUB.into(), 1)]),
        submission_attributions: BTreeMap::from([(
            SUB.into(),
            SubmissionAttribution {
                router_session_id: Some(ROUTER.into()),
                origin_message_id: Some(QUESTION.into()),
                ..Default::default()
            },
        )]),
        ..Default::default()
    };
    flowy_agent_core::SessionIndex {
        active: Some(ROUTER.into()),
        sessions: vec![router, worker],
        ..Default::default()
    }
    .save(root)
    .unwrap();
    let handle = open(root);
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let record = work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        work_events::CommitResultInput {
            router_id: ROUTER,
            worker_id: WORK,
            receipt_id: None,
            attempt_id: None,
            submission_id: Some(SUB),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .unwrap()
    .record;
    assert_eq!(record.body, claim);
    assert_eq!(record.missing_items, missing);
    assert_eq!(record.artifact_ids, Vec::<String>::new());

    handle
}

fn latest_window(handle: &AgentHandle) -> ChatHistoryWindow {
    handle.chat_history_window(&ChatHistoryWindowRequest {
        session_id: ROUTER.into(),
        view_instance: 1,
        request_seq: 1,
        direction: ChatHistoryDirection::Latest,
        max_turns: 1,
        max_bytes: 4096,
        known_revision: None,
        known_summary_revision: None,
    })
}

fn check_views(handle: &AgentHandle, claim: &str, missing: bool) {
    let full = handle.chat_history();
    let window = latest_window(handle);
    let board = handle.session_board_snapshot_inputs(ROUTER, &[]);
    let child = &board.sessions[0].child_works[0];
    assert_eq!(child.work_id, WORK);
    if missing {
        assert_eq!(child.state, ChildWorkState::Partial);
        assert_eq!(child.missing_items, [FILE]);
    } else {
        assert_eq!(child.state, ChildWorkState::Delivered);
        assert_eq!(child.missing_items, Vec::<String>::new());
    }
    for history in [&full, &window.history] {
        if !missing {
            let status = &history.question_statuses[0];
            assert_eq!(status.origin_key, format!("msg:{QUESTION}"));
            assert_eq!(status.phase, QuestionTurnPhase::Completed);
        }
        let index = history.rows.iter().position(|line|
            matches!(line, ChatLine::Assistant {text, ..} if text.contains(claim))
        ).unwrap();
        assert_eq!(history.role_at(index), ChatLineRole::PublicReply);
    }
    let inspector = handle.session_inspector_snapshot(ROUTER, false);
    for rows in [
        &full.rows,
        &window.history.rows,
        &board.sessions[0].lines,
        &inspector.lines,
    ] {
        let replies: Vec<_> = rows
            .iter()
            .filter_map(|line| match line {
                ChatLine::Assistant { text, .. } if text.contains(claim) => {
                    Some(text)
                }
                _ => None,
            })
            .collect();
        assert_eq!(replies.len(), 1);
        assert_eq!(
            replies[0].matches(WARNING).count(),
            usize::from(missing),
            "{replies:?}"
        );
    }
}

#[test]
fn public_claim_keeps_missing_receipt_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let claim = "Delivered report.csv.";
    let handle = settle(dir.path(), claim, &[FILE]);
    check_views(&handle, claim, true);
    drop(handle);
    check_views(&open(dir.path()), claim, true);
}

#[test]
fn override_clears_only_the_obsolete_warning_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let claim = "Delivered the file.\n缺项：区域统计";
    let handle = settle(root, claim, &["区域统计", FILE]);
    check_views(&handle, claim, true);
    supplement_report(root, &handle);
    check_views(&handle, claim, false);
    drop(handle);
    let reopened = open(root);
    check_views(&reopened, claim, false);

    check_revised_summary(root, reopened, claim);
}

#[test]
fn supplement_clears_explicit_file_gap_only() {
    for (claim, missing) in [
        ("缺项：report.csv、区域统计", &[FILE, "区域统计"][..]),
        (
            "缺项：区域统计、report.csv。",
            &["区域统计", "report.csv。", FILE],
        ),
        (
            "Missing: 区域统计, report.csv.",
            &["区域统计", "report.csv.", FILE],
        ),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let handle = settle(root, claim, missing);
        if claim.starts_with(WARNING) {
            check_views(&handle, claim, true);
        }
        for text in direct_replies(&handle) {
            assert_eq!(text.matches(claim).count(), 1, "{text}");
            assert_eq!(text.matches(FILE).count(), 1, "{text}");
        }
        supplement_report(root, &handle);

        // Capture the direct replies before installing a summary for the same
        // question. A cache hit and a fresh handle must show the same correction.
        let live = direct_replies(&handle);
        drop(handle);
        let reopened = open(root);
        let restored = direct_replies(&reopened);
        check_revised_summary(root, reopened, claim);
        for text in live.into_iter().chain(restored) {
            assert_eq!(text.matches("缺项：区域统计").count(), 1, "{text}");
            assert_eq!(text.matches("已补交：report.csv").count(), 1, "{text}");
            assert_eq!(text.matches(FILE).count(), 1, "{text}");
            assert!(!text.contains(WARNING), "{text}");
        }
    }

    // The same formal receipt also fulfills a format-only contract.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let claim = "缺项：*.csv、区域统计";
    let handle = settle_report(
        root,
        claim,
        &["*.csv", "区域统计"],
        RequiredDeliverable {
            filename: None,
            extension: "csv".into(),
        },
    );
    assert_eq!(
        handle.work_status(SUB).unwrap().outcome,
        Some(SubmissionOutcome::Partial {
            missing: vec!["*.csv".into()]
        })
    );
    for text in direct_replies(&handle) {
        assert_eq!(text.matches(claim).count(), 1, "{text}");
    }
    supplement_report(root, &handle);
    let live = direct_replies(&handle);
    drop(handle);
    let reopened = open(root);
    let restored = direct_replies(&reopened);
    check_revised_summary(root, reopened, claim);
    for text in live.into_iter().chain(restored) {
        assert_eq!(text.matches("缺项：区域统计").count(), 1, "{text}");
        assert_eq!(text.matches("已补交：").count(), 1, "{text}");
        assert!(!text.contains("缺项：*.csv"), "{text}");
    }
}

fn direct_replies(handle: &AgentHandle) -> [String; 4] {
    let full = handle.chat_history();
    let window = latest_window(handle).history;
    for history in [&full, &window] {
        let index = history.rows.iter().position(|line|
            matches!(line, ChatLine::Assistant { text, .. } if text.contains("区域统计"))
        ).unwrap();
        assert_eq!(history.role_at(index), ChatLineRole::PublicReply);
    }
    [
        full.rows,
        window.rows,
        handle
            .session_board_snapshot_inputs(ROUTER, &[])
            .sessions
            .remove(0)
            .lines,
        handle.session_inspector_snapshot(ROUTER, false).lines,
    ]
    .map(|rows| {
        let mut replies = rows.into_iter().filter_map(|line| match line {
            ChatLine::Assistant { text, .. } if text.contains("区域统计") => {
                Some(text)
            }
            _ => None,
        });
        let text = replies.next().unwrap();
        assert!(replies.next().is_none());
        text
    })
}

fn supplement_report(root: &Path, handle: &AgentHandle) {
    let path = root.join("sessions/workspaces").join(WORK).join(FILE);
    let bytes = b"total\n17\n";
    std::fs::write(&path, bytes).unwrap();
    let report = crate::delivery::DeliveryStore::new(root.join("delivery"))
        .record_report_bytes_with_revision(
            &path,
            bytes,
            Vec::new(),
            Some(1),
            now_ms(),
        )
        .unwrap();
    let id = handle
        .override_deliver_artifact(
            WORK,
            &report.id,
            &path.display().to_string(),
        )
        .unwrap();
    let status = handle.work_status(SUB).unwrap();
    assert_eq!(status.outcome, Some(SubmissionOutcome::Completed));
    assert_eq!(status.delivered_artifact_ids, [id]);
}

fn check_revised_summary(root: &Path, reopened: AgentHandle, claim: &str) {
    // A later contract must not bring back a fulfilled file warning in the
    // original summary, nor suppress an independent gap from the prose.
    let engine = lock(&reopened.inner.engine).clone().unwrap();
    assert!(
        engine
            .record_question_summary(
                ROUTER,
                QUESTION,
                &[(format!("sub:{SUB}"), 1)],
                "Summary.".into()
            )
            .unwrap()
    );
    engine
        .set_session_work_contract(
            WORK,
            WorkContract {
                revision: 2,
                required_items: vec![RequiredDeliverable {
                    filename: Some("detail.csv".into()),
                    extension: "csv".into(),
                }],
                ..Default::default()
            },
            Some("submission-00000000000000000000000000000003"),
        )
        .unwrap();
    drop(engine);
    drop(reopened);
    let next = open(root);
    assert_eq!(next.child_works(ROUTER)[0].contract_revision, Some(2));
    for rows in [
        next.chat_history().rows,
        latest_window(&next).history.rows,
        next.session_board_snapshot_inputs(ROUTER, &[])
            .sessions
            .remove(0)
            .lines,
        next.session_inspector_snapshot(ROUTER, false).lines,
    ] {
        let summary = rows.iter().find_map(|line| match line {
            ChatLine::Assistant { text, .. }
                if text.starts_with("Summary.") =>
            {
                Some(text.as_str())
            }
            _ => None,
        });
        assert_eq!(summary, Some("Summary.\n\n缺项：区域统计"));
    }
    let saved = flowy_agent_core::SessionIndex::load(root).unwrap();
    assert_eq!(saved.get(ROUTER).unwrap().question_results[0].body, claim);
}

#[test]
fn partial_work_does_not_emit_a_completed_badge() {
    let dir = tempfile::tempdir().unwrap();
    let handle = settle(dir.path(), "Delivered the file.", &[FILE]);
    assert_eq!(handle.child_works(ROUTER)[0].state, ChildWorkState::Partial);
    for history in [handle.chat_history(), latest_window(&handle).history] {
        assert_eq!(history.question_statuses, Vec::<QuestionTurnStatus>::new());
    }
}

#[test]
fn partial_work_preserves_sibling_phase_priority() {
    use ChildWorkState as Work;
    use QuestionTurnPhase as Phase;
    let dir = tempfile::tempdir().unwrap();
    let handle = settle(dir.path(), "report.csv", &[FILE]);
    let partial = handle.child_works(ROUTER).pop().unwrap();
    assert_eq!(partial.state, Work::Partial);
    let mut sibling = partial.clone();
    sibling.work_id = "other".into();
    sibling.missing_items.clear();
    for (state, expected) in [
        (Work::AwaitingApproval, Some(Phase::WaitingForUser)),
        (Work::Running, Some(Phase::Running)),
        (Work::Retrying, Some(Phase::Retrying)),
        (Work::Queued, Some(Phase::Queued)),
        (Work::NeedsVerification, Some(Phase::NeedsVerification)),
        (Work::Failed, Some(Phase::Failed)),
        (Work::Stopped, Some(Phase::Stopped)),
        (Work::Delivered, None),
        (Work::Completed, None),
    ] {
        sibling.state = state;
        for works in [[&partial, &sibling], [&sibling, &partial]] {
            let status = build_question_turn_status(&QuestionStatusInput {
                origin_key: format!("msg:{QUESTION}"),
                turn_index: 0,
                is_pending_followup: false,
                is_active_turn: false,
                works: &works,
                cards: &[],
                results: &[],
            });
            assert_eq!(status.map(|s| s.phase), expected, "{state:?}");
        }
    }
}
