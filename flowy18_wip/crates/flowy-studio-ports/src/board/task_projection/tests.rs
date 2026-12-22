use std::collections::BTreeMap;

use flowy_agent::{
    BoardSessionInput, SessionSummary, SubmissionAttribution, TurnStatus,
    WorkAccessMode,
};

use super::{
    BoardAssignmentInput, BoardAttempt, BoardOriginAlias, BoardSnapshotInputs,
    BoardTaskInput, ChatLine, ChildWorkState, ChildWorkSummary,
    QuestionResultRecord, SessionOrigin, SessionRole, TaskBoard,
    TaskBoardScope, TaskKey, TurnScope, project_task_board,
};

const ROOT: &str = "main";

fn home() -> TaskBoardScope {
    TaskBoardScope::new(ROOT, TurnScope::home(), 1).unwrap()
}

fn task() -> BoardTaskInput<'static> {
    scoped_task("home")
}

fn scoped_task(scope_key: &str) -> BoardTaskInput<'_> {
    BoardTaskInput {
        key: TaskKey {
            root_session_id: ROOT,
            scope_key,
            task_id: "weather",
            goal_rev: 2,
        },
        title: "查天气",
    }
}

fn worker(id: &str, scope: &TurnScope) -> ChildWorkSummary {
    ChildWorkSummary {
        work_id: id.into(),
        root_session_id: ROOT.into(),
        title: "查天气".into(),
        access_mode: WorkAccessMode::ReadWrite,
        origin: scope.origin.clone(),
        workspace_root: scope.workspace.as_ref().map(|ws| ws.root.clone()),
        state: ChildWorkState::Completed,
        turn_status: TurnStatus::Completed,
        contract_revision: Some(5),
        heartbeat: None,
        pending_cards: Vec::new(),
        delivered_artifact_ids: Vec::new(),
        verified_passed: false,
        missing_items: Vec::new(),
        objects: Vec::new(),
        last_stop_handoff: None,
        updated_at: 1,
    }
}

fn inputs(child_works: Vec<ChildWorkSummary>) -> BoardSnapshotInputs {
    BoardSnapshotInputs {
        engine_ready: true,
        active_session_id: Some(ROOT.into()),
        worker_root_ids: child_works
            .iter()
            .map(|work| (work.work_id.clone(), ROOT.into()))
            .collect(),
        sessions: vec![BoardSessionInput {
            summary: SessionSummary {
                id: ROOT.into(),
                title: "主对话".into(),
                updated_at: 1,
                project_id: None,
                workspace_root: None,
                pinned: false,
                archived: false,
                permission_mode: flowy_agent::PermissionMode::Auto,
                effective_permission_mode: flowy_agent::PermissionMode::Auto,
            },
            role: SessionRole::Router,
            lines: vec![ChatLine::User {
                text: "查天气".into(),
                message_id: Some("origin".into()),
                submission: None,
            }],
            status: TurnStatus::Idle,
            heartbeat: None,
            preview: None,
            latest_reported_context: None,
            turn_usage_index: flowy_agent::SessionTurnUsageIndex::default(),
            child_works,
            own_pending_cards: Vec::new(),
        }],
        ..BoardSnapshotInputs::default()
    }
}

fn result() -> QuestionResultRecord {
    QuestionResultRecord {
        worker_id: "w".into(),
        result_key: "receipt:r".into(),
        receipt_id: Some("r".into()),
        attempt_id: Some("current".into()),
        submission_id: Some("turn".into()),
        origin_message_id: Some("origin".into()),
        contract_revision: 5,
        delivered_to_chat: true,
        body: "晴，22°C".into(),
        ..QuestionResultRecord::default()
    }
}

fn binding(answer: &QuestionResultRecord) -> BoardAssignmentInput<'_> {
    BoardAssignmentInput {
        key: task().key,
        assignment_id: "weather-lookup",
        work_id: "w",
        receipt_id: "r",
        receipt_state: ChildWorkState::Completed,
        attempt: Some(BoardAttempt {
            attempt_id: "current",
            submission_id: "turn",
            origin_message_id: "origin",
            origin_alias: None,
            contract_revision: 5,
            result: Some(answer),
        }),
    }
}

fn project(
    snapshot: &BoardSnapshotInputs,
    assignments: &[BoardAssignmentInput<'_>],
) -> TaskBoard {
    project_task_board(snapshot, &home(), &[task()], assignments)
        .expect("valid root")
        .into_current(Some(&home()))
        .expect("same authorization")
}

#[test]
fn task_results_require_exact_receipt_and_never_copy_newer_worker_files() {
    let mut current = worker("w", &TurnScope::home());
    current.delivered_artifact_ids = vec!["unrelated".into()];
    current.contract_revision = Some(6);
    let snapshot = inputs(vec![current]);
    let mut answer = result();
    answer.artifact_ids = vec!["first".into(), "second".into()];
    let board = project(&snapshot, &[binding(&answer)]);
    let role = &board.tasks[0].assignments[0];
    assert_eq!(role.artifacts, ["first", "second"]);
    assert_eq!(role.conclusion, None);
    for mismatch in [
        QuestionResultRecord {
            receipt_id: Some("other".into()),
            ..answer.clone()
        },
        QuestionResultRecord {
            attempt_id: Some("other".into()),
            ..answer.clone()
        },
        QuestionResultRecord {
            submission_id: Some("other".into()),
            ..answer.clone()
        },
        QuestionResultRecord {
            origin_message_id: Some("other".into()),
            ..answer.clone()
        },
        QuestionResultRecord {
            contract_revision: 6,
            ..answer.clone()
        },
        QuestionResultRecord {
            delivered_to_chat: false,
            ..answer.clone()
        },
        QuestionResultRecord {
            missing_items: vec!["missing".into()],
            ..answer
        },
    ] {
        let board = project(&snapshot, &[binding(&mismatch)]);
        assert_eq!(
            board.tasks[0].assignments[0].artifacts,
            Vec::<String>::new()
        );
    }
}

#[test]
fn planned_task_is_unassigned_without_members_or_receipts() {
    let snapshot = inputs(Vec::new());
    let board = project(&snapshot, &[]);
    assert_eq!(board.tasks.len(), 1);
    assert_eq!(board.tasks[0].task_id, "weather");
    assert!(!board.tasks[0].has_assignment);
    assert_eq!(board.ungrouped, []);

    let mut member = worker("w", &TurnScope::home());
    member.workspace_root =
        Some(std::env::temp_dir().join("sessions/workspaces/w"));
    let snapshot = inputs(vec![member]);
    let board = project(&snapshot, &[]);
    assert_eq!(board.ungrouped[0].work_id, "w");
    assert!(!board.tasks[0].has_assignment);
    assert_eq!(board.tasks[0].assignments, []);
}

#[test]
fn same_title_does_not_bridge_projects_unknown_or_wrong_roots() {
    let project_scope =
        TurnScope::project(Some("A".into()), std::env::temp_dir().join("a"));
    let other =
        TurnScope::project(Some("B".into()), std::env::temp_dir().join("b"));
    let mut unknown = worker("unknown", &project_scope);
    unknown.origin = SessionOrigin::Unknown;
    let mut wrong_root = worker("wrong", &project_scope);
    wrong_root.root_session_id = "other".into();
    let mut snapshot = inputs(vec![
        worker("same", &project_scope),
        worker("other", &other),
        worker("home", &TurnScope::home()),
        unknown,
        wrong_root,
        worker("stale-owner", &project_scope),
    ]);
    snapshot
        .worker_root_ids
        .insert("stale-owner".into(), "other".into());
    let scope = TaskBoardScope::new(ROOT, project_scope, 1).unwrap();
    let local = scoped_task(scope.scope_key());
    let mut outside = scoped_task(scope.scope_key());
    outside.key.root_session_id = "other";
    let unrelated = TaskBoardScope::new(ROOT, other, 1).unwrap();
    let foreign = scoped_task(unrelated.scope_key());
    assert_ne!(scope.scope_key(), unrelated.scope_key());
    assert!(
        project_task_board(&snapshot, &scope, &[], &[])
            .unwrap()
            .into_current(Some(&unrelated))
            .is_none()
    );
    let board = project_task_board(
        &snapshot,
        &scope,
        &[task(), local, outside, foreign],
        &[],
    )
    .unwrap()
    .into_current(Some(&scope))
    .unwrap();
    assert_eq!(board.tasks.len(), 1);
    assert_eq!(board.ungrouped.len(), 1);
    assert_eq!(board.ungrouped[0].work_id, "same");
}

#[test]
fn invalid_scope_or_unavailable_router_cannot_publish_a_batch() {
    let mut snapshot = inputs(Vec::new());
    let mut invalid = TurnScope::home();
    invalid.origin = SessionOrigin::Unknown;
    assert!(TaskBoardScope::new(ROOT, invalid.clone(), 1).is_none());
    invalid.origin = SessionOrigin::Project {
        project_id: Some("A".into()),
    };
    assert!(TaskBoardScope::new(ROOT, invalid, 1).is_none());
    snapshot.engine_ready = false;
    assert!(project_task_board(&snapshot, &home(), &[task()], &[]).is_none());
    snapshot.engine_ready = true;
    snapshot.sessions[0].summary.archived = true;
    assert!(project_task_board(&snapshot, &home(), &[task()], &[]).is_none());
}

#[test]
fn same_size_replacement_and_revocation_reject_old_batches() {
    let before = inputs(vec![worker("old", &TurnScope::home())]);
    let after = inputs(vec![worker("new", &TurnScope::home())]);
    let fresh = TaskBoardScope::new(ROOT, TurnScope::home(), 2).unwrap();
    let collect = || project_task_board(&before, &home(), &[], &[]).unwrap();
    assert!(collect().into_current(Some(&fresh)).is_none());
    assert!(collect().into_current(None).is_none());
    let board = project_task_board(&after, &fresh, &[task()], &[])
        .unwrap()
        .into_current(Some(&fresh))
        .unwrap();
    assert_eq!(board.ungrouped[0].work_id, "new");
    assert_eq!(board.tasks.len(), 1);
}

#[test]
fn current_public_answer_needs_no_artifact_and_does_not_settle_the_task() {
    let mut snapshot = inputs(vec![
        worker("w", &TurnScope::home()),
        worker("reviewer", &TurnScope::home()),
    ]);
    snapshot.sessions[0].child_works[1].state = ChildWorkState::Running;
    let answer = result();
    let review = BoardAssignmentInput {
        work_id: "reviewer",
        assignment_id: "review",
        receipt_id: "second",
        receipt_state: ChildWorkState::Running,
        attempt: None,
        ..binding(&answer)
    };
    let board = project(&snapshot, &[binding(&answer), review]);
    assert_eq!(board.ungrouped, []);
    let task = &board.tasks[0];
    assert!(task.has_assignment);
    assert_eq!(task.assignments.len(), 2);
    assert_eq!(task.assignments[0].conclusion.as_deref(), Some("晴，22°C"));
    assert_eq!(task.assignments[1].member.state, ChildWorkState::Running);
    assert_eq!(task.assignments[1].conclusion, None);
    assert_eq!(
        snapshot.sessions[0].child_works[0].delivered_artifact_ids,
        Vec::<String>::new()
    );
}

#[test]
fn only_visible_same_scope_router_attribution_can_resolve_an_origin_alias() {
    let mut snapshot = inputs(vec![worker("w", &TurnScope::home())]);
    snapshot.sessions[0].lines = vec![ChatLine::User {
        text: "查天气".into(),
        message_id: Some("sub-1".into()),
        submission: None,
    }];
    let answer = result();
    let check =
        |scope: &TaskBoardScope,
         attrs: &BTreeMap<String, SubmissionAttribution>| {
            let mut row = binding(&answer);
            row.attempt.as_mut().unwrap().origin_alias =
                BoardOriginAlias::from_attributions(scope, "sub-1", attrs);
            project(&snapshot, &[row]).tasks[0].assignments[0]
                .conclusion
                .clone()
        };
    let mut attrs = BTreeMap::new();
    assert_eq!(check(&home(), &attrs), None);
    let mut attr = SubmissionAttribution {
        origin_message_id: Some("origin".into()),
        ..SubmissionAttribution::default()
    };
    attrs.insert("invisible".into(), attr.clone());
    assert_eq!(check(&home(), &attrs), None);
    let current = home();
    let mut invisible = binding(&answer);
    invisible.attempt.as_mut().unwrap().origin_alias =
        BoardOriginAlias::from_attributions(&current, "invisible", &attrs);
    assert!(invisible.attempt.as_ref().unwrap().origin_alias.is_some());
    assert_eq!(
        project(&snapshot, &[invisible]).tasks[0].assignments[0].conclusion,
        None
    );
    attrs.insert("sub-1".into(), attr.clone());
    assert_eq!(check(&home(), &attrs).as_deref(), Some("晴，22°C"));
    let stale = TaskBoardScope::new(ROOT, TurnScope::home(), 0).unwrap();
    assert_eq!(check(&stale, &attrs), None);
    let other = TaskBoardScope::new(
        ROOT,
        TurnScope::project(Some("B".into()), std::env::temp_dir().join("b")),
        1,
    )
    .unwrap();
    assert_eq!(check(&other, &attrs), None);
    attr.router_session_id = Some("other".into());
    attrs.insert("sub-1".into(), attr.clone());
    assert_eq!(check(&home(), &attrs), None);
    attr.router_session_id = Some(ROOT.into());
    attr.origin_message_id = Some("different-origin".into());
    attrs.insert("sub-1".into(), attr);
    assert_eq!(check(&home(), &attrs), None);
}

#[test]
fn current_binding_wins_in_both_orders_and_off_page_members_stay_assigned() {
    let snapshot = inputs(vec![worker("w", &TurnScope::home())]);
    let answer = result();
    for stale_index in [0, 1] {
        let mut rows = [binding(&answer), binding(&answer)];
        rows[stale_index].key.goal_rev = 1;
        rows[stale_index].assignment_id = "old";
        let board = project(&snapshot, &rows);
        assert_eq!(board.tasks[0].assignments.len(), 1);
        assert_eq!(
            board.tasks[0].assignments[0].assignment_id,
            "weather-lookup"
        );
        assert_eq!(board.ungrouped, []);
    }

    let mut outside = binding(&answer);
    outside.key.task_id = "next-page";
    let board = project(&snapshot, &[outside]);
    assert_eq!(board.ungrouped, []);
    assert!(!board.tasks[0].has_assignment);
    let unavailable = project(&inputs(vec![]), &[binding(&answer)]);
    assert!(unavailable.tasks[0].has_assignment);
    assert_eq!(unavailable.tasks[0].assignments, []);
}

#[test]
fn public_labels_strip_control_lines_ids_and_credentials_and_omit_empty_text() {
    let controls = "TOOL_APPROVAL_REQUIRED: 控制数据\nwork_id=w-12345678901";
    let text = format!("核准完毕\n{controls}");
    let mut member = worker("w", &TurnScope::home());
    member.title.clone_from(&text);
    let mut snapshot = inputs(vec![member]);
    let mut answer = result();
    answer.body.clone_from(&text);
    let row = BoardTaskInput {
        title: &text,
        ..task()
    };
    let board =
        project_task_board(&snapshot, &home(), &[row], &[binding(&answer)])
            .unwrap()
            .into_current(Some(&home()))
            .unwrap();
    let task = &board.tasks[0];
    assert_eq!(task.title.as_deref(), Some("核准完毕"));
    assert_eq!(
        task.assignments[0].member.title.as_deref(),
        Some("核准完毕")
    );
    assert_eq!(task.assignments[0].conclusion.as_deref(), Some("核准完毕"));

    snapshot.sessions[0].child_works[0].title = controls.into();
    answer.body = controls.into();
    let empty = project(&snapshot, &[binding(&answer)]);
    assert_eq!(empty.tasks[0].assignments[0].conclusion, None);
    assert_eq!(empty.tasks[0].assignments[0].member.title, None);
    answer.body = "晴 api_key=my-secret-value".into();
    let redacted = project(&snapshot, &[binding(&answer)]);
    let conclusion = redacted.tasks[0].assignments[0]
        .conclusion
        .as_ref()
        .unwrap();
    assert!(conclusion.contains('晴'));
    assert!(!conclusion.contains("my-secret-value"));
}

#[test]
fn old_attempt_private_and_partial_results_are_never_projected() {
    let mut snapshot = inputs(vec![worker("w", &TurnScope::home())]);
    for answer in [
        QuestionResultRecord {
            attempt_id: Some("previous".into()),
            ..result()
        },
        QuestionResultRecord {
            submission_id: Some("other".into()),
            ..result()
        },
        QuestionResultRecord {
            receipt_id: Some("other".into()),
            ..result()
        },
        QuestionResultRecord {
            contract_revision: 4,
            ..result()
        },
        QuestionResultRecord {
            worker_id: "other".into(),
            ..result()
        },
        QuestionResultRecord {
            origin_message_id: None,
            ..result()
        },
        QuestionResultRecord {
            delivered_to_chat: false,
            ..result()
        },
        QuestionResultRecord {
            delivered_via_router_message: true,
            ..result()
        },
        QuestionResultRecord {
            legacy_fallback: true,
            ..result()
        },
        QuestionResultRecord {
            is_error: true,
            ..result()
        },
        QuestionResultRecord {
            missing_items: vec!["source".into()],
            ..result()
        },
        QuestionResultRecord {
            artifact_ids: vec!["file".into()],
            ..result()
        },
    ] {
        let board = project(&snapshot, &[binding(&answer)]);
        assert_eq!(board.tasks[0].assignments[0].conclusion, None);
    }
    let answer = result();
    let mut stale = binding(&answer);
    stale.key.goal_rev = 1;
    let board = project(&snapshot, &[stale]);
    assert_eq!(board.tasks[0].assignments, []);
    assert_eq!(board.ungrouped.len(), 1);
    snapshot.sessions[0].lines.clear();
    assert_eq!(
        project(&snapshot, &[binding(&answer)]).tasks[0].assignments[0]
            .conclusion,
        None
    );
}

#[test]
fn reused_worker_keeps_distinct_on_and_off_page_assignments() {
    let snapshot = inputs(vec![worker("w", &TurnScope::home())]);
    let answer = result();
    for reverse in [false, true] {
        let mut second = task();
        second.key.task_id = "next";
        let queued = BoardAssignmentInput {
            key: second.key,
            assignment_id: "next-lookup",
            receipt_id: "next-receipt",
            receipt_state: ChildWorkState::Queued,
            attempt: None,
            ..binding(&answer)
        };
        let mut rows = [binding(&answer), queued];
        if reverse {
            rows.reverse();
        }
        let board =
            project_task_board(&snapshot, &home(), &[task(), second], &rows)
                .expect("one receipt per task on a reused worker")
                .into_current(Some(&home()))
                .unwrap();
        assert_eq!(board.ungrouped, []);
        assert_eq!(board.tasks.len(), 2);
        assert!(
            board
                .tasks
                .iter()
                .all(|row| row.has_assignment && row.assignments.len() == 1)
        );
        let first = &board.tasks[0].assignments[0];
        assert_eq!(first.receipt_id, "r");
        assert_eq!(first.conclusion.as_deref(), Some("晴，22°C"));
        let second = &board.tasks[1].assignments[0];
        assert_eq!(second.receipt_id, "next-receipt");
        assert_eq!(second.attempt_id, None);
        assert_eq!(second.conclusion, None);
        assert_eq!(second.member.state, ChildWorkState::Queued);

        let first_page = project(&snapshot, &rows);
        assert_eq!(first_page.ungrouped, []);
        assert_eq!(first_page.tasks, &board.tasks[..1]);
    }
}

#[test]
fn off_page_worker_ownership_does_not_hide_an_unrelated_assignment() {
    let snapshot = inputs(vec![worker("w", &TurnScope::home())]);
    let answer = result();
    let mut outside = binding(&answer);
    outside.key.task_id = "other-page";
    let pending = BoardAssignmentInput {
        assignment_id: "queued",
        receipt_id: "new-receipt",
        receipt_state: ChildWorkState::Queued,
        attempt: None,
        ..binding(&answer)
    };
    let board = project(&snapshot, &[outside, pending]);
    assert_eq!(board.ungrouped, []);
    assert_eq!(board.tasks[0].assignments.len(), 1);
    let queued = &board.tasks[0].assignments[0];
    assert_eq!(queued.assignment_id, "queued");
    assert_eq!(queued.member.state, ChildWorkState::Queued);
    assert_eq!(queued.conclusion, None);
}

#[test]
fn latest_member_activity_cannot_overwrite_an_earlier_receipt() {
    let answer = result();
    for state in [
        ChildWorkState::Queued,
        ChildWorkState::Running,
        ChildWorkState::Failed,
    ] {
        let mut snapshot = inputs(vec![worker("w", &TurnScope::home())]);
        let work = &mut snapshot.sessions[0].child_works[0];
        work.state = state;
        work.contract_revision = Some(6);
        let mut next = binding(&answer);
        next.key.task_id = "outside";
        next.assignment_id = "another";
        next.receipt_id = "later";
        next.receipt_state = state;
        let attempt = next.attempt.as_mut().unwrap();
        attempt.attempt_id = "new";
        attempt.submission_id = "other-turn";
        attempt.contract_revision = 6;
        attempt.result = None;
        let mut rows = [binding(&answer), next];
        for _ in 0..2 {
            let board = project(&snapshot, &rows);
            let earlier = &board.tasks[0].assignments[0];
            assert_eq!(earlier.member.state, ChildWorkState::Completed);
            assert_eq!(earlier.conclusion, None);
            rows.reverse();
        }
    }
}
