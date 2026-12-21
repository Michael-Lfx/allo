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
fn team_live_new_primary_router_retains_explicit_folder_on_commit(
    cx: &mut gpui::TestAppContext,
) {
    let (panel, dir, cx) = build_harness(cx, "team-first-folder", false);
    cx.simulate_resize(gpui::size(gpui::px(1350.), gpui::px(860.)));
    let folder = dir.join("selected");
    std::fs::create_dir_all(&folder).unwrap();
    draw_settled(cx);
    let (root, bound) = panel.update(cx, |p, cx| {
        p.set_host_owns_shell_top_bar(true, cx);
        assert!(p.agent.active_session_id().is_none());
        let bound = p.bind_draft_workspace(&folder, cx).expect("bind");
        let before = p.agent.context_generation();
        // Simulate the first successful active receipt with the actual Router
        // creation and UI commit handler, without contacting a model.
        let root = p.agent.create_router_session().expect("first Home Router");
        assert!(p.agent.context_generation() > before);
        p.test_commit_active_submission(0, true, cx);
        assert!(p.draft_workspace.is_none());
        p.drawer.update(cx, |d, cx| {
            d.drawer_open = true;
            cx.notify();
        });
        cx.notify();
        (root, bound)
    });
    draw_settled(cx);
    let mut first = member("first", &root, ChildWorkState::Running);
    first.origin = SessionOrigin::Project { project_id: None };
    first.workspace_root = Some(bound);
    let home = member("home", &root, ChildWorkState::Running);
    push_members(&panel, cx, vec![home.clone(), first.clone()]);
    click(cx, "drawer-team-open");
    assert!(cx.debug_bounds("team-node-member-first").is_some());
    assert!(cx.debug_bounds("team-node-member-home").is_none());

    // A later active Home turn can have the same root and host generation.
    // Its explicit absence of a folder must retire the preceding projection.
    panel.update(cx, |p, cx| {
        assert!(p.agent.active_workspace().is_none());
        let before = p.agent.context_generation();
        p.test_commit_active_submission(0, true, cx);
        assert_eq!(p.agent.context_generation(), before);
    });
    draw_settled(cx);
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
