use super::*;
use crate::board_projection::StudioReadSnapshot;
use flowy_agent::{
    AgentWorkspace, ChildWorkState, ChildWorkSummary, SessionOrigin,
    WorkAccessMode,
};
use gpui::{Focusable as _, Modifiers, VisualTestContext};
use gpui_kit::test::TestQueryExt as _;

fn member(id: &str, root: &str, state: ChildWorkState) -> ChildWorkSummary {
    ChildWorkSummary {
        work_id: id.into(),
        root_session_id: root.into(),
        title: "核对数据".into(),
        access_mode: WorkAccessMode::ReadOnly,
        origin: SessionOrigin::Home,
        workspace_root: None,
        state,
        turn_status: TurnStatus::Completed,
        contract_revision: None,
        heartbeat: None,
        pending_cards: vec![],
        delivered_artifact_ids: vec![],
        verified_passed: false,
        missing_items: vec![],
        objects: vec![],
        last_stop_handoff: None,
        updated_at: 1,
    }
}

fn click(cx: &mut VisualTestContext, label: &'static str) {
    let bounds = cx
        .debug_bounds(label)
        .unwrap_or_else(|| panic!("{label} missing"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw_settled(cx);
}

fn push_members(
    panel: &gpui::Entity<StudioPanel>,
    cx: &mut VisualTestContext,
    works: Vec<ChildWorkSummary>,
) {
    panel.update(cx, |panel, cx| {
        let sid = panel.agent.active_session_id().unwrap();
        let mut snapshot = StudioReadSnapshot::from_board_inputs(
            &panel.agent.board_snapshot_inputs(&[]),
            (
                panel.agent.context_generation(),
                panel.agent.router_task_revision(),
            ),
        );
        snapshot.engine_ready = true;
        let root = snapshot
            .sessions
            .iter_mut()
            .find(|session| session.summary.id == sid)
            .expect("host Router");
        root.child_works = works;
        panel.read_snapshot = snapshot;
        panel.read_snapshot_rev += 1;
        panel.sync_drawer_read_context_quiet(cx);
        cx.notify();
    });
    draw_settled(cx);
}

fn open<'a>(
    cx: &'a mut gpui::TestAppContext,
    tag: &str,
) -> (
    gpui::Entity<StudioPanel>,
    String,
    PathBuf,
    &'a mut VisualTestContext,
) {
    let (panel, dir, cx) = build_harness(cx, tag, false);
    cx.simulate_resize(gpui::size(gpui::px(1350.), gpui::px(860.)));
    let root = panel.update(cx, |panel, cx| {
        let root = panel.agent.create_router_session().expect("fresh session");
        panel.open_session(&root, cx);
        panel.surface = StudioSurface::Chat;
        panel.drawer.update(cx, |drawer, cx| {
            drawer.drawer_open = true;
            cx.notify();
        });
        cx.notify();
        root
    });
    draw_settled(cx);
    (panel, root, dir, cx)
}

#[gpui::test]
fn team_live_prepared_task_without_workers_disappears_on_revocation(
    cx: &mut gpui::TestAppContext,
) {
    use flowy_studio_ports::task_projection::{TaskBoard, TaskRow};
    let (panel, root, _dir, cx) = open(cx, "team-plan");
    panel.update(cx, |panel, cx| {
        let board = TaskBoard {
            root_session_id: root.clone(),
            scope_key: panel.agent.active_context_scope_key().unwrap(),
            turn_scope: flowy_agent::TurnScope::home(),
            access_epoch: panel.agent.context_generation(),
            task_revision: panel.agent.router_task_revision(),
            tasks: vec![TaskRow {
                task_id: "plan-1".into(),
                goal_rev: 1,
                title: Some("Prepare report".into()),
                has_assignment: false,
                assignments: vec![],
                preparing: vec!["role".into()],
                unavailable: 0,
            }],
            ungrouped: vec![],
        };
        panel.drawer.update(cx, |drawer, cx| {
            drawer.sync_read_context_quiet(
                Some(root.clone()),
                None,
                std::sync::Arc::from([]),
            );
            drawer.sync_task_board(Some(std::sync::Arc::new(board)));
            drawer.sync_team_root(Some(root.clone()), cx);
            drawer.focus_team_task("plan-1".into(), cx);
        });
    });
    draw_settled(cx);
    // The board deliberately renders a summary instead of a tree when
    // there are no members. A generic empty drawer cannot satisfy this.
    panel.read_with(cx, |panel, cx| {
        let drawer = panel.drawer.read(cx);
        let active = drawer.drawer_deck.active();
        let DrawerTabId::TeamTask(key) = active else {
            panic!("expected a prepared task tab");
        };
        assert_eq!(key.task_id, "plan-1");
        assert_eq!(drawer.drawer_tab_label(active), "Prepare report");
    });
    assert!(cx.debug_bounds("team-canvas-summary-stage").is_some());
    assert!(cx.debug_bounds("team-canvas-unassigned-task").is_some());
    assert!(cx.debug_bounds("team-node-root").is_none());
    assert!(cx.debug_bounds("drawer-team-empty").is_none());
    panel.update(cx, |panel, cx| {
        panel.drawer.update(cx, |drawer, cx| {
            drawer.sync_task_board(None);
            drawer.sync_team_root(Some(root.clone()), cx);
            assert!(drawer.task_board().is_none());
            assert_eq!(drawer.drawer_deck.tabs(), &[DrawerTabId::Blank]);
        });
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("team-node-root").is_none());
    assert!(cx.debug_bounds("team-canvas-summary-stage").is_none());
    assert!(cx.debug_bounds("team-canvas-unassigned-task").is_none());
    assert!(cx.debug_bounds("team-canvas-root").is_none());
    assert!(cx.debug_bounds("drawer-team-open").is_some());
}

#[gpui::test]
fn team_live_empty_run_done_failed_idle_detail_and_draft(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, _dir, cx) = open(cx, "team-live");
    let draft = panel.read_with(cx, |p, _| p.prompt.clone());
    cx.update(|w, cx| {
        draft.update(cx, |s, cx| {
            s.set_value("draft 123", w, cx);
            s.focus(w, cx);
            s.set_selected_range(1..4, cx);
        });
    });
    draw_settled(cx);
    let check = |cx: &mut VisualTestContext| {
        cx.update(|w, cx| {
            assert_eq!(
                panel.read(cx).agent.active_session_id().as_ref(),
                Some(&root)
            );
            assert_eq!(panel.read(cx).prompt, draft);
            let s = draft.read(cx);
            assert_eq!(s.value().as_ref(), "draft 123");
            assert_eq!(s.selected_range(), 1..4);
            assert!(s.focus_handle(cx).is_focused(w));
        });
    };
    check(cx);
    click(cx, "drawer-team-open");
    assert!(cx.debug_bounds("drawer-team-empty").is_some());
    check(cx);
    for state in [
        ChildWorkState::Running,
        ChildWorkState::Completed,
        ChildWorkState::Failed,
        ChildWorkState::Idle,
    ] {
        push_members(&panel, cx, vec![member("worker", &root, state)]);
        assert!(cx.debug_bounds("team-node-root").is_some(), "{state:?}");

        assert!(cx.debug_bounds("team-node-member-worker").is_some());
        assert!(cx.debug_bounds("team-node-idle-cluster").is_none());
        assert!(cx.debug_bounds("team-canvas-results-strip").is_none());
        check(cx);
    }
    push_members(
        &panel,
        cx,
        ["worker", "other", "third"]
            .map(|id| member(id, &root, ChildWorkState::Idle))
            .to_vec(),
    );
    click(cx, "team-node-idle-cluster");
    click(cx, "team-node-member-worker");
    assert!(cx.debug_bounds("team-canvas-detail-panel").is_some());
    check(cx);
    click(cx, "drawer-team-back");
    assert!(cx.debug_bounds("team-canvas-root").is_none());
    check(cx);
    click(cx, "drawer-team-open");
    assert!(cx.debug_bounds("team-canvas-detail-panel").is_none());
    check(cx);
}

#[gpui::test]
fn team_live_same_root_two_projects_unknown_and_old_snapshot(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, dir, cx) = open(cx, "team-projects");
    let agent = panel.read_with(cx, |p, _| p.agent.clone());
    let home = member("home", &root, ChildWorkState::Running);
    let mut a = member("a", &root, ChildWorkState::Running);
    a.origin = SessionOrigin::Project {
        project_id: Some("a".into()),
    };
    a.workspace_root = Some(dir.clone());
    let mut b = a.clone();
    b.work_id = "b".into();
    b.origin = SessionOrigin::Project {
        project_id: Some("b".into()),
    };
    let mut unknown = a.clone();
    unknown.work_id = "unknown".into();
    unknown.origin = SessionOrigin::Unknown;
    let mut missing = a.clone();
    missing.work_id = "missing".into();
    missing.workspace_root = None;
    let mut moved = a.clone();
    moved.work_id = "moved".into();
    moved.workspace_root = Some(dir.join("foreign"));
    let other = member("foreign", "other", ChildWorkState::Running);
    let dup = member("dup", &root, ChildWorkState::Running);
    push_members(
        &panel,
        cx,
        vec![home, a, b, unknown, missing, moved, other, dup.clone(), dup],
    );
    click(cx, "drawer-team-open");
    let assert_only = |cx: &mut VisualTestContext, current: &str| {
        for (name, selector) in [
            ("home", "team-node-member-home"),
            ("a", "team-node-member-a"),
            ("b", "team-node-member-b"),
            ("unknown", "team-node-member-unknown"),
            ("missing", "team-node-member-missing"),
            ("moved", "team-node-member-moved"),
            ("foreign", "team-node-member-foreign"),
            ("dup", "team-node-member-dup"),
        ] {
            assert_eq!(
                cx.debug_bounds(selector).is_some(),
                current == name,
                "{current} saw {name}"
            );
        }
    };
    assert_only(cx, "home");
    for id in ["a", "b", "a"] {
        agent.set_workspace_for_new_sessions(Some(AgentWorkspace {
            project_id: id.into(),
            root: dir.clone(),
        }));
        panel.update(cx, |p, cx| {
            p.sync_drawer_read_context_quiet(cx);
            cx.notify();
        });
        draw_settled(cx);
        assert_only(cx, id);
    }
    // An active Router change invalidates the still cached old snapshot.
    let next = agent.create_router_session().expect("second session");
    assert_ne!(root, next);
    panel.update(cx, |p, cx| {
        p.sync_drawer_read_context_quiet(cx);
        cx.notify();
    });
    draw_settled(cx);
    assert_only(cx, "");
    assert!(cx.debug_bounds("team-canvas-root").is_none());
}

#[gpui::test]
fn team_live_real_shell_folder_binding_survives_draft_clear(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, dir, cx) = open(cx, "team-folders");
    let a = dir.join("workspace-a");
    let b = dir.join("workspace-b");
    for path in [&a, &b] {
        std::fs::create_dir_all(path).unwrap();
    }
    let home = member("home", &root, ChildWorkState::Running);
    let mut first = member("first", &root, ChildWorkState::Running);
    first.origin = SessionOrigin::Project { project_id: None };
    first.workspace_root = Some(a.clone());
    let mut second = first.clone();
    second.work_id = "second".into();
    second.workspace_root = Some(b.clone());
    let mut named = first.clone();
    named.work_id = "named".into();
    named.origin = SessionOrigin::Project {
        project_id: Some("named".into()),
    };
    panel.update(cx, |p, cx| p.set_host_owns_shell_top_bar(true, cx));
    push_members(&panel, cx, vec![home, first, second, named]);
    click(cx, "drawer-team-open");
    assert!(cx.debug_bounds("team-node-member-home").is_some());
    for folder in [&a, &b, &a] {
        panel.update(cx, |p, cx| {
            p.bind_draft_workspace(folder, cx).unwrap();
            assert_eq!(p.agent.active_session_id().as_ref(), Some(&root));
        });
        draw_settled(cx);
        for clear in [false, true] {
            if clear {
                // A committed turn clears the draft without a selection change.
                panel.update(cx, |p, cx| {
                    p.draft_workspace = None;
                    p.read_snapshot_rev += 1;
                    p.sync_drawer_read_context_quiet(cx);
                    cx.notify();
                });
                draw_settled(cx);
            }
            assert!(cx.debug_bounds("team-node-member-home").is_none());
            assert!(cx.debug_bounds("team-node-member-named").is_none());
            assert_eq!(
                cx.debug_bounds("team-node-member-first").is_some(),
                folder == &a
            );
            assert_eq!(
                cx.debug_bounds("team-node-member-second").is_some(),
                folder == &b
            );
        }
    }
    panel.update(cx, |p, cx| {
        p.apply_draft_workspace(None);
        p.sync_drawer_read_context_quiet(cx);
        cx.notify();
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("team-node-member-home").is_some());
    assert!(cx.debug_bounds("team-node-member-first").is_none());
}

#[gpui::test]
fn team_live_retired_cold_submit_keeps_folder_and_draft(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, dir, cx) = build_harness(cx, "team-first-folder", false);
    let folder = dir.join("selected");
    std::fs::create_dir_all(&folder).unwrap();
    draw_settled(cx);
    let (bound, before) = panel.update(cx, |p, cx| {
        p.set_host_owns_shell_top_bar(true, cx);
        assert!(p.agent.active_session_id().is_none());
        let bound = p.bind_draft_workspace(&folder, cx).expect("bind");
        let before = p.agent.context_generation();
        p.catalog_loading = true;
        p.cloud_ready = false;
        p.fill_prompt("保留这份项目草稿", cx);
        p.send_prompt(cx);
        assert_eq!(p.notice, Some("chat.legacy_session_handoff_hint"));
        assert!(!p.submission_pending);
        (bound, before)
    });
    draw_settled(cx);
    panel.update(cx, |p, cx| {
        assert_eq!(p.agent.context_generation(), before);
        assert_eq!(p.draft_workspace.as_ref(), Some(&bound));
        assert_eq!(p.agent.active_bound_workspace().as_ref(), Some(&bound));
        assert_eq!(p.prompt_text(cx), "保留这份项目草稿");
        assert!(p.agent.active_session_id().is_none());
        assert!(p.agent.primary_router_id().is_none());
        assert!(p.agent.list_sessions().is_empty());
        assert_eq!(p.agent.pending_acceptances().len(), 0);
    });
}

// The submitted turn can still publish a board refresh after its prompt
// has been committed. Drain that real update before supplying test members.
fn settle_opus_before_snapshot(
    panel: &gpui::Entity<StudioPanel>,
    cx: &mut VisualTestContext,
) {
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(std::time::Duration::from_secs(10));
    loop {
        let idle = panel.update(cx, |p, cx| {
            let idle = p.agent.running_session_count() == 0;
            let updates = p.agent.drain_updates();
            p.process_agent_updates(updates, cx);
            idle
        });
        if idle {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "opus turn still active"
        );
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    draw_settled(cx);
}

#[gpui::test]
fn team_live_opus_commit_preserves_folder_until_explicit_clear(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, root, dir, cx) = open(cx, "team-opus-folder");
    let folder = dir.join("selected");
    std::fs::create_dir_all(&folder).unwrap();
    let (bound, before) = panel.update(cx, |p, cx| {
        p.set_host_owns_shell_top_bar(true, cx);
        p.agent.bind_opus_for_test(&root).unwrap();
        assert!(p.agent.is_opus_session(&root));
        let bound = p.bind_draft_workspace(&folder, cx).expect("bind");
        let before = p.agent.context_generation();
        p.catalog_loading = false;
        p.cloud_ready = true;
        p.catalog.replace(vec![flowy_agent::CatalogModel {
            id: "test-model".into(),
            name: "Test model".into(),
            ..Default::default()
        }]);
        p.fill_prompt("修订作品首章", cx);
        p.send_prompt(cx);
        assert!(p.submission_pending);
        (bound, before)
    });
    draw_settled(cx);
    panel.update(cx, |p, cx| {
        assert!(!p.submission_pending);
        assert_eq!(p.notice, None);
        assert_eq!(p.agent.context_generation(), before);
        assert_eq!(p.agent.active_session_id().as_ref(), Some(&root));
        assert_eq!(p.draft_workspace.as_ref(), Some(&bound));
        assert_eq!(p.prompt_text(cx), "");
        assert!(p.agent.session_lines(&root).iter().any(|row| matches!(
            row, ChatLine::User {text, ..} if text == "修订作品首章"
        )));
    });
    let mut first = member("first", &root, ChildWorkState::Running);
    first.origin = SessionOrigin::Project { project_id: None };
    first.workspace_root = Some(bound);
    let home = member("home", &root, ChildWorkState::Running);
    settle_opus_before_snapshot(&panel, cx);
    push_members(&panel, cx, vec![home.clone(), first.clone()]);
    click(cx, "drawer-team-open");
    assert!(cx.debug_bounds("team-node-member-first").is_some());
    assert!(cx.debug_bounds("team-node-member-home").is_none());

    // Clearing the selection is explicit. A later commit must not bring
    // the previous folder back or change the host generation.
    let cleared = panel.update(cx, |p, cx| {
        p.apply_draft_workspace(None);
        assert!(p.draft_workspace.is_none());
        assert!(p.agent.active_workspace().is_none());
        let cleared = p.agent.context_generation();
        p.fill_prompt("继续整理作品目录", cx);
        p.send_prompt(cx);
        assert!(p.submission_pending);
        cleared
    });
    draw_settled(cx);
    panel.update(cx, |p, cx| {
        assert!(!p.submission_pending);
        assert_eq!(p.notice, None);
        assert_eq!(p.prompt_text(cx), "");
        assert_eq!(p.agent.context_generation(), cleared);
        assert_eq!(p.agent.active_session_id().as_ref(), Some(&root));
        assert!(p.draft_workspace.is_none());
    });
    settle_opus_before_snapshot(&panel, cx);
    push_members(&panel, cx, vec![home, first]);
    assert!(cx.debug_bounds("team-node-member-home").is_some());
    assert!(cx.debug_bounds("team-node-member-first").is_none());
}

#[gpui::test]
fn team_live_history_folds_after_scope_and_conflict_filtering(
    cx: &mut gpui::TestAppContext,
) {
    use ChildWorkState::*;
    let (panel, root, _dir, cx) = open(cx, "team-history");
    click(cx, "drawer-team-open");
    let mut works = vec![
        member("first", &root, Completed),
        member("second", &root, Stopped),
        member("dup", &root, Idle),
        member("dup", "foreign", Delivered),
    ];
    push_members(&panel, cx, works.clone());
    assert!(cx.debug_bounds("team-node-idle-cluster").is_none());
    assert!(cx.debug_bounds("team-node-member-first").is_some());
    assert!(cx.debug_bounds("team-node-member-dup").is_none());
    works.push(member("third", &root, Delivered));
    push_members(&panel, cx, works.clone());
    click(cx, "team-node-idle-cluster");
    assert!(cx.debug_bounds("team-node-member-first").is_some());
    push_members(&panel, cx, works);
    let fold = cx.update(|window, _| {
        ["收起", "Collapse"]
            .into_iter()
            .flat_map(|label| window.find_all_by_label(label))
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("expanded history has a collapse button")
            .bounds()
    });
    cx.simulate_click(fold.center(), Modifiers::none());
    draw_settled(cx);
    assert!(cx.debug_bounds("team-node-idle-cluster").is_some());
    assert!(cx.debug_bounds("team-node-member-first").is_none());
}

#[gpui::test]
fn team_task_reactivation_restores_source_camera_and_rejects_replaced_assignment(
    cx: &mut gpui::TestAppContext,
) {
    use crate::drawer::tab_bar_view::TeamTarget;
    use flowy_studio_ports::task_projection::{
        TaskAssignment, TaskBoard, TaskMember, TaskRow,
    };
    use std::sync::Arc;
    let (panel, root, _dir, cx) = open(cx, "team-source");
    let drawer = panel.read_with(cx, |p, _| p.drawer.clone());
    let assignment = |id: &str| TaskAssignment {
        artifacts: if id == "a-1" {
            vec![
                "one".into(),
                "two".into(),
                "missing".into(),
                "foreign".into(),
            ]
        } else {
            vec![]
        },
        assignment_id: id.into(),
        receipt_id: format!("receipt-{id}"),
        attempt_id: Some("first".into()),
        submission_id: None,
        origin_message_id: None,
        contract_revision: Some(1),
        member: TaskMember {
            work_id: "shared".into(),
            title: Some("Same member".into()),
            state: ChildWorkState::Completed,
        },
        conclusion: (id != "a-1").then(|| id.into()),
    };
    let make_board = |scope_key, access_epoch, task_revision| TaskBoard {
        root_session_id: root.clone(),
        scope_key,
        turn_scope: flowy_agent::TurnScope::home(),
        access_epoch,
        task_revision,
        tasks: ["a", "b"]
            .into_iter()
            .map(|id| TaskRow {
                task_id: id.into(),
                goal_rev: 1,
                title: Some("Same title".into()),
                has_assignment: true,
                assignments: vec![
                    assignment(&format!("{id}-1")),
                    assignment(&format!("{id}-2")),
                ],
                preparing: vec![],
                unavailable: 0,
            })
            .collect(),
        ungrouped: vec![],
    };
    let board = panel.read_with(cx, |p, _| {
        make_board(
            p.agent.active_context_scope_key().unwrap(),
            p.agent.context_generation(),
            p.agent.router_task_revision(),
        )
    });
    let a = TeamTarget::new(&board, &board.tasks[0], None);
    let b = TeamTarget::new(&board, &board.tasks[1], None);
    let one = TeamTarget::new(
        &board,
        &board.tasks[0],
        Some(&board.tasks[0].assignments[0]),
    );
    let two = TeamTarget::new(
        &board,
        &board.tasks[0],
        Some(&board.tasks[0].assignments[1]),
    );
    assert_ne!(one, two);
    assert!(!one.includes(&board.tasks[0].assignments[1]));
    let feed = drawer.read_with(cx, |d, _| d.feed.clone());
    feed.update(cx, |feed, cx| {
        let items = ["one", "two", "missing", "foreign", "latest"]
            .into_iter()
            .map(|id| {
                serde_json::from_value(serde_json::json!({
                    "id":id,"title":"report.csv",
                    "source_session_id":if id=="foreign"{"other"}else{"shared"},
                    "availability":if id=="missing"{"missing"}else{"available"}
                }))
                .unwrap()
            })
            .collect();
        feed.set_artifacts(items, cx);
    });
    drawer.update(cx, |d, cx| {
        d.sync_read_context_quiet(
            Some(root.clone()),
            None,
            Arc::from([member("shared", &root, ChildWorkState::Completed)]),
        );
        d.sync_task_board(Some(Arc::new(board)));
        d.sync_team_root(Some(root.clone()), cx);
        d.focus_team_target(a.clone(), cx);
    });
    draw_settled(cx);
    assert!(cx.debug_bounds("team-node-root").is_some());
    assert!(cx.debug_bounds("team-node-member-shared").is_some());
    assert!(cx.debug_bounds("team-result-0").is_some());
    assert!(cx.debug_bounds("team-result-1").is_some());
    assert!(cx.debug_bounds("team-result-2").is_none());
    assert!(cx.debug_bounds("team-public-answer").is_some());
    let original = drawer.read_with(cx, |d, _| d.active_team_canvas());
    let zoom = original.update(cx, |view, cx| {
        view.zoom_by_factor(1.25, cx);
        view.camera().zoom
    });
    drawer.update(cx, |d, cx| {
        d.open_work_inspector_local(
            InspectedWork::Session {
                id: "shared".into(),
                title: "Member".into(),
            },
            cx,
        );
        d.focus_team_target(b.clone(), cx);
    });
    draw_settled(cx);
    drawer.update(cx, |d, cx| {
        assert_ne!(d.active_team_canvas().entity_id(), original.entity_id());
        let inspector = DrawerTabId::WorkInspector("shared".into());
        d.select_drawer_tab(&inspector, cx);
        d.close_drawer_tab(&inspector, cx);
        assert_eq!(d.drawer_deck.active(), &DrawerTabId::TeamTask(a.clone()));
        assert!(d.drawer_deck.contains(&DrawerTabId::TeamTask(b)));
    });
    draw_settled(cx);
    drawer.update(cx, |d, cx| {
        let restored = d.active_team_canvas();
        assert_eq!(restored.entity_id(), original.entity_id());
        assert!((restored.read(cx).camera().zoom - zoom).abs() < f32::EPSILON);
        d.focus_team_target(one.clone(), cx);
        d.focus_team_target(two.clone(), cx);
        assert!(d.drawer_deck.contains(&DrawerTabId::TeamTask(one.clone())));
        assert_eq!(d.drawer_deck.active(), &DrawerTabId::TeamTask(two.clone()));
        let current = d.task_board().unwrap();
        let mut board = make_board(
            current.scope_key.clone(),
            current.access_epoch,
            current.task_revision,
        );
        board.tasks[0].assignments[0].attempt_id = Some("retry".into());
        d.sync_task_board(Some(Arc::new(board)));
        d.sync_team_root(Some(root.clone()), cx);
        assert!(!d.drawer_deck.contains(&DrawerTabId::TeamTask(one.clone())));
        d.focus_team_target(one, cx);
        assert_eq!(d.drawer_deck.active(), &DrawerTabId::TeamTask(two));
    });
}
