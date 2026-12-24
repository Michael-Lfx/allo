//! Exercise real dispatch, receipt binding and settlement. Only the final
//! model turn is supplied locally, with no external provider or tool.
use crate::handle::*;
use flowy_agent_core::{QuestionResultRecord, WorkContract};

const ORIGIN: &str = "submission-00000000000000000000000000000001";
const FIRST: &str = "submission-00000000000000000000000000000002";
const SECOND: &str = "submission-00000000000000000000000000000003";
const PROMPT: &str =
    "华东 7、华南 10，请按加法计算 7+10 的合计，并列出区域汇总。";
const REPLY: &str = "合计 17。\n缺项：区域汇总";
const GAP: &str = "区域汇总";

fn message(id: &str, role: Role, text: &str) -> Message {
    Message {
        id: id.into(),
        source: if role == Role::User {
            MessageSource::User
        } else {
            MessageSource::Model {
                provider: "offline".into(),
                model: "history".into(),
            }
        },
        role,
        content: vec![ContentBlock::text(text)],
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: None,
        submission: None,
    }
}

fn conversation(root: &Path) -> (AgentHandle, String) {
    let handle =
        AgentHandle::with_config(root.to_owned(), LlmConfig::default());
    let router = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    assert!(
        engine
            .append_message(&router, message(ORIGIN, Role::User, PROMPT))
            .unwrap()
    );
    lock(&handle.inner.state.live)
        .get_mut(&router)
        .unwrap()
        .projection
        .lines
        .push(ChatLine::User {
            text: PROMPT.into(),
            message_id: Some(ORIGIN.into()),
            submission: None,
        });
    (handle, router)
}

fn dispatch(
    handle: &AgentHandle,
    router: &str,
    request: &str,
    brief: &str,
) -> DispatchWorkResult {
    handle
        .inner
        .dispatch_work_from_router(
            router,
            router::DispatchWorkRequest {
                brief: brief.into(),
                requested_mode: Some(WorkAccessMode::ReadOnly),
                caller_submission_id: Some(ORIGIN.into()),
                request_id: Some(request.into()),
                ..Default::default()
            },
        )
        .unwrap()
}

fn finish(
    handle: &AgentHandle,
    router: &str,
    sent: &DispatchWorkResult,
    sub: &str,
    reply: &str,
) -> QuestionResultRecord {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let queue = AcceptanceQueue::new(handle.inner.state.root.clone());
    let id = sent.receipt_id.as_str();
    let worker = sent.work_id.as_str();
    let mut rec = engine.session(worker).unwrap();
    let (mut lease, attempt) = handle
        .inner
        .state
        .work_pool
        .claim_work_for_test(&rec, id, sub, 60_000)
        .unwrap();
    let claim = queue.take(id, &attempt, now_ms(), 60_000).unwrap().unwrap();
    assert_eq!(claim.origin_message_id.as_deref(), Some(ORIGIN));
    assert_eq!(claim.expected_task_version, Some(1));
    assert_eq!(claim.expected_deliverables.len(), 0);
    assert!(queue.bind(id, &attempt, worker, sub, now_ms()).unwrap());

    let mut attr = rec.receipt_attributions[id].clone();
    attr.attempt_id = Some(attempt.clone());
    rec.submission_attributions.insert(sub.into(), attr);
    rec.submission_revisions.insert(sub.into(), 1);
    let mut user = message(sub, Role::User, &claim.text);
    user.dispatch_receipt_id = Some(id.into());
    rec.messages.push(user);
    rec.messages.push(message("answer", Role::Assistant, reply));
    rec.status = TurnState::Completed;
    rec.submission_outcomes
        .insert(sub.into(), SubmissionOutcome::Completed);
    engine.insert_session(rec).unwrap();
    lock(&handle.inner.state.live)
        .get_mut(worker)
        .unwrap()
        .status = TurnStatus::Completed;

    let record = work_events::commit_worker_question_result(
        &engine,
        &handle.inner.state,
        work_events::CommitResultInput {
            router_id: router,
            worker_id: worker,
            receipt_id: Some(id),
            attempt_id: Some(&attempt),
            submission_id: Some(sub),
            is_error: false,
            error_body: None,
        },
    )
    .unwrap()
    .unwrap()
    .record;
    assert!(queue.complete(id, &attempt, now_ms()).unwrap());
    assert!(lease.settle(flowy_agent_store::WorkQueueStatus::Completed));
    assert!(
        record.delivered_to_chat && !record.is_error && !record.legacy_fallback
    );
    assert_eq!(record.body, reply);
    assert_eq!(record.submission_id.as_deref(), Some(sub));
    assert_eq!(record.contract_revision, 1);
    assert_eq!(record.receipt_id.as_deref(), Some(id));
    assert_eq!(record.attempt_id.as_deref(), Some(attempt.as_str()));
    record
}

fn settle(
    handle: &AgentHandle,
    router: &str,
    reply: &str,
) -> QuestionResultRecord {
    let sent = dispatch(handle, router, "regional", PROMPT);
    finish(handle, router, &sent, FIRST, reply)
}

fn histories(handle: &AgentHandle, router: &str) -> [ChatHistory; 2] {
    let window = handle.chat_history_window(&ChatHistoryWindowRequest {
        session_id: router.into(),
        view_instance: 1,
        request_seq: 1,
        direction: ChatHistoryDirection::Latest,
        max_turns: 1,
        max_bytes: 4096,
        known_revision: None,
        known_summary_revision: None,
    });
    [handle.chat_history(), window.history]
}

fn assert_partial(work: &ChildWorkSummary) {
    assert_eq!(work.state, ChildWorkState::Partial);
    assert_eq!(work.missing_items, [GAP]);
    assert!(!work.verified_passed);
}

#[test]
fn sc03c_explicit_gap_survives_success_prose() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, "已完成，合计 17。\n缺项：区域汇总");
    assert_eq!(record.missing_items, [GAP]);
    let works = handle.child_works(&router);
    assert_eq!(works.len(), 1);
    assert_eq!(works[0].work_id, record.worker_id);
    assert_partial(&works[0]);
    for history in histories(&handle, &router) {
        assert_eq!(history.question_statuses.len(), 0);
    }
}

#[test]
fn sc03c_only_current_tagged_gaps_count() {
    let missing = |text: &str| work_events::extract_result_evidence(text).2;
    for body in [
        "引用历史：“缺项：区域汇总”",
        "> 缺项：区域汇总",
        "示例：缺项：区域汇总",
        "```text\nMissing: region\n```",
        "不存在缺项：区域汇总",
        "缺项：无",
        "缺项：无。合计 17。",
        "缺项：区域汇总（已补齐）。合计 17。",
        "Missing: none. Already counted.",
        "缺项：区域汇总（已补齐）",
        "Missing: none",
        "无法访问区域数据，请提供读取权限。",
    ] {
        assert!(missing(body).is_empty(), "{body}");
    }
    for body in [
        "示例：缺项：旧条目\n缺项：区域汇总",
        "缺项：区域汇总；来源：https://example.test",
        "示例：\n缺项：旧条目\n缺项：区域汇总",
        "Done. Missing: 区域汇总",
        "已完成，缺项：区域汇总",
        "缺项：区域汇总。合计 17。",
        "未获取到：区域汇总",
        "合计 17（来源：https://example.test 截至：19:15 缺项：区域汇总）",
        "Missing: 区域汇总",
        "缺项：旧条目（已补齐）、区域汇总",
    ] {
        assert_eq!(missing(body), [GAP], "{body}");
    }
    assert_eq!(
        missing("Missing: invoice.v2.csv. Next step."),
        ["invoice.v2.csv"]
    );
}

#[test]
fn sc03c_text_only_creates_no_file_obligation() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, REPLY);
    assert_eq!(record.missing_items, [GAP]);
    assert_eq!(record.artifact_ids.len(), 0);
    let worker = lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .session(&record.worker_id)
        .unwrap();
    assert!(
        worker
            .work_contract
            .is_none_or(|c| c.required_items.is_empty())
    );
    assert_eq!(worker.delivery_commits.len(), 0);
    let child = &handle.child_works(&router)[0];
    assert_eq!(child.objects.len(), 0);
    assert_eq!(child.delivered_artifact_ids.len(), 0);
    for history in histories(&handle, &router) {
        assert!(
            !history
                .rows
                .iter()
                .any(|row| matches!(row, ChatLine::Artifact { .. }))
        );
    }
}

#[test]
fn sc03c_gap_preserves_sibling_state_and_priority() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, REPLY);
    let peer = dispatch(&handle, &router, "addition", "独立复核加法合计");
    assert_ne!(record.worker_id, peer.work_id);
    for history in histories(&handle, &router) {
        assert_eq!(history.question_statuses.len(), 1);
        assert_eq!(
            history.question_statuses[0].phase,
            QuestionTurnPhase::Queued
        );
        assert_eq!(
            history.question_statuses[0].work_id.as_deref(),
            Some(peer.work_id.as_str())
        );
    }
    let complete = finish(&handle, &router, &peer, SECOND, "已核算合计 17。");
    assert_eq!(complete.missing_items.len(), 0);
    let works = handle.child_works(&router);
    assert_eq!(works.len(), 2);
    let other = works.iter().find(|w| w.work_id == peer.work_id).unwrap();
    assert_eq!(other.state, ChildWorkState::Completed);
    assert_eq!(other.missing_items.len(), 0);
    assert_partial(
        works
            .iter()
            .find(|w| w.work_id == record.worker_id)
            .unwrap(),
    );
    for history in histories(&handle, &router) {
        // Only the independent peer completed. The partial work must never
        // receive its sibling's success badge, including in windowed history.
        assert_eq!(history.question_statuses.len(), 1);
        let status = &history.question_statuses[0];
        assert_eq!(status.work_id.as_deref(), Some(peer.work_id.as_str()));
        assert_eq!(status.phase, QuestionTurnPhase::Completed);
    }
}

fn check_views(handle: &AgentHandle, router: &str) {
    let board = handle
        .session_board_snapshot_inputs(router, &[])
        .sessions
        .remove(0);
    let inspector = handle.session_inspector_snapshot(router, true);
    let [full, window] = histories(handle, router);
    for rows in [&full.rows, &window.rows, &board.lines, &inspector.lines] {
        let answers: Vec<_> = rows
            .iter()
            .filter_map(|row| match row {
                ChatLine::Assistant { text, .. } if text.contains(REPLY) => {
                    Some(text)
                }
                _ => None,
            })
            .collect();
        assert_eq!(answers.len(), 1);
        assert_eq!(answers[0].matches("缺项：区域汇总").count(), 1);
    }
    for history in [&full, &window] {
        assert!(
            history.question_statuses.is_empty(),
            "{:?}",
            history.question_statuses
        );
    }
    assert_partial(&handle.child_works(router)[0]);
    assert_partial(&board.child_works[0]);
    assert_partial(&inspector.sibling_works[0]);
}

#[test]
fn sc03c_gap_reopens_in_chat_window_and_board() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, REPLY);
    assert_eq!(record.missing_items, [GAP]);
    let saved = flowy_agent_core::SessionIndex::load(dir.path()).unwrap();
    let persisted = &saved.get(&router).unwrap().question_results[0];
    assert_eq!(persisted.body, REPLY);
    assert_eq!(persisted.missing_items, [GAP]);
    check_views(&handle, &router);
    drop(handle);
    let reopened =
        AgentHandle::with_config(dir.path().to_owned(), LlmConfig::default());
    reopened.select_session(&router).unwrap();
    check_views(&reopened, &router);
}

#[test]
fn sc03c_new_revision_does_not_inherit_gap() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, REPLY);
    assert_eq!(record.missing_items, [GAP]);
    // Stage v2 before its first reply. The latest message still belongs to v1.
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .set_session_work_contract(
            &record.worker_id,
            WorkContract {
                revision: 2,
                ..Default::default()
            },
            Some(SECOND),
        )
        .unwrap();
    let child = &handle.child_works(&router)[0];
    assert_eq!(child.contract_revision, Some(2));
    assert_eq!(child.missing_items.len(), 0);
    assert_ne!(child.state, ChildWorkState::Partial);
    assert_eq!(
        engine.session(&router).unwrap().question_results[0].missing_items,
        [GAP]
    );
}

#[test]
fn sc03c_same_line_gap_survives_success_prose() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let record = settle(&handle, &router, "已完成，合计 17。缺项：区域汇总");
    for body in ["已完成，合计 17；缺项：区域汇总", "Done; Missing: 区域汇总"]
    {
        assert_eq!(
            work_events::extract_result_evidence(body).2,
            [GAP],
            "{body}"
        );
    }
    assert_eq!(record.missing_items, [GAP]);
    assert_partial(&handle.child_works(&router)[0]);
    for history in histories(&handle, &router) {
        assert_eq!(history.question_statuses.len(), 0);
    }
}

#[test]
fn sc03c_examples_cannot_hide_a_formal_gap() {
    let examples = [
        "引用历史：\n> 缺项：report.csv",
        "引用历史：\n缺项：report.csv",
        "示例：\n缺项：report.csv",
        "```text\n缺项：report.csv\n```",
        "引用历史：结果（来源：https://example.test 截至：19:15 缺项：report.csv）",
    ];
    let actual = examples.map(|body| {
        let record = QuestionResultRecord {
            body: body.into(),
            missing_items: vec!["report.csv".into()],
            ..Default::default()
        };
        (
            work_events::extract_result_evidence(body).2,
            work_events::render_question_result_text(&record),
        )
    });
    assert_eq!(
        actual,
        examples.map(|body| (
            Vec::<String>::new(),
            format!("{body}\n\n缺项：report.csv")
        ))
    );
}

#[test]
fn child_works_preserves_retry_dead_and_partial_gap_under_cancelled_noise() {
    let dir = tempfile::tempdir().unwrap();
    let (handle, router) = conversation(dir.path());
    let other_router = handle.create_router_session().unwrap();
    let queue = AcceptanceQueue::new(dir.path().to_path_buf());
    for i in 0..30_u64 {
        let noise = queue.accept(None, "cancelled history", 1 + i).unwrap();
        assert!(queue.cancel(&noise.id, 1 + i).unwrap());
    }

    // Dead receipt superseded by `retry_dead` (dead=true, cancelled=true) whose
    // replacement is then cancelled must still project as Failed.
    let dead_work = dispatch(&handle, &router, "retry-dead", "复核失败重试");
    queue
        .take(&dead_work.receipt_id, "att-dead", now_ms(), 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .give_up(&dead_work.receipt_id, "att-dead", now_ms())
            .unwrap()
    );
    let retried = queue
        .retry_dead(&dead_work.receipt_id, now_ms())
        .unwrap()
        .unwrap();
    assert!(queue.cancel(&retried.id, now_ms()).unwrap());

    // Foreign router worker stays isolated.
    let foreign = handle
        .inner
        .dispatch_work_from_router(
            &other_router,
            router::DispatchWorkRequest {
                brief: "独立租户任务".into(),
                requested_mode: Some(WorkAccessMode::ReadOnly),
                request_id: Some("foreign-dead".into()),
                ..Default::default()
            },
        )
        .unwrap();
    queue
        .take(&foreign.receipt_id, "att-foreign", now_ms(), 60_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .give_up(&foreign.receipt_id, "att-foreign", now_ms())
            .unwrap()
    );
    let foreign_retried = queue
        .retry_dead(&foreign.receipt_id, now_ms())
        .unwrap()
        .unwrap();
    assert!(queue.cancel(&foreign_retried.id, now_ms()).unwrap());

    // Settled partial worker alongside noisy history.
    let partial = settle(&handle, &router, REPLY);

    let works = handle.child_works(&router);
    assert_eq!(works.len(), 2);
    let dead_summary = works
        .iter()
        .find(|w| w.work_id == dead_work.work_id)
        .unwrap();
    assert_eq!(dead_summary.state, ChildWorkState::Failed);
    let partial_summary = works
        .iter()
        .find(|w| w.work_id == partial.worker_id)
        .unwrap();
    assert_partial(partial_summary);

    let other_works = handle.child_works(&other_router);
    assert_eq!(other_works.len(), 1);
    assert_eq!(other_works[0].work_id, foreign.work_id);
    assert_eq!(other_works[0].state, ChildWorkState::Failed);
}
