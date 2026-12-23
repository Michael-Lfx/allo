//! Pure data/geometry/lifecycle tests and standalone headless GPUI tests for
//! the R8 A2 native team collaboration canvas (`V01`–`V06`, `P01`–`P20`,
//! `S01`–`S12`).

use std::cell::RefCell;
use std::rc::Rc;

use flowy_agent::ChildWorkState;
use flowy_ui::{MotionPolicy, ThemeMode, ThemeOptions};
use gpui::{
    AppContext as _, IntoElement, Modifiers, MouseButton, ParentElement,
    PlatformInput, Render, ScrollDelta, ScrollEvent, Styled, TestAppContext,
    VisualTestContext, Window, div, point, px,
};

use super::fixtures::{
    PScenarioExpectation, PScenarioOptions, build_duplicate_title_scene,
    build_many_members_scene, build_p_scene, default_scope, member,
    s_group_traces,
};
use super::layout::{
    CARD_HEIGHT_PX, CanvasPoint, SIDE_MARGIN_PX, TeamCanvasCamera, TeamNodeId,
    column_capacity, compute_tree_layout, compute_visibility_plan,
    hit_test_screen,
};
use super::lifecycle::{
    OwnerLifecycleOp, SceneApplyOutcome, SceneLifecycleGuard,
    SnapshotOwnerState,
};
use super::scene::{
    ResultAvailability, TaskAcceptanceState, TaskKey, TeamCanvasLabels,
    TeamCanvasScene, TeamResultItem, TeamResultKind, TeamStageKind,
    TeamTaskSummary, TeamWorkLane, WorkKey, classify_work_state,
    is_executing_state, project_scene,
};
use super::{TeamCanvasEvent, TeamCanvasView};

fn settle_frames(vcx: &mut VisualTestContext, max_frames: usize) -> bool {
    for _ in 0..max_frames {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        let next = vcx.update(Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        if next == 0 {
            return true;
        }
    }
    false
}

struct SizedCanvasHarness {
    canvas: gpui::Entity<TeamCanvasView>,
    width: f32,
    height: f32,
    visible: bool,
}

impl Render for SizedCanvasHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .w(px(self.width))
            .h(px(self.height))
            .children(self.visible.then(|| self.canvas.clone()))
    }
}

type CanvasTestTuple<'a> = (
    gpui::Entity<SizedCanvasHarness>,
    gpui::Entity<TeamCanvasView>,
    Rc<RefCell<Vec<TeamCanvasEvent>>>,
    &'a mut VisualTestContext,
);

fn open_canvas_window(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    dark: bool,
    labels: TeamCanvasLabels,
) -> CanvasTestTuple<'_> {
    open_canvas_window_in_mode(cx, width, height, dark, labels, false)
}

fn open_canvas_window_in_mode(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    dark: bool,
    labels: TeamCanvasLabels,
    session_members: bool,
) -> CanvasTestTuple<'_> {
    let events: Rc<RefCell<Vec<TeamCanvasEvent>>> =
        Rc::new(RefCell::new(Vec::new()));
    let events_sub = Rc::clone(&events);
    let mut canvas_out: Option<gpui::Entity<TeamCanvasView>> = None;
    let (harness, vcx) = cx.add_window_view(|_window, cx| {
        let opts = ThemeOptions {
            mode: if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            ..ThemeOptions::default()
        };
        let ui = flowy_ui::UiContext::new(opts, dark, cx);
        let canvas = cx.new(|cx| {
            if session_members {
                TeamCanvasView::for_session(ui, labels, cx)
            } else {
                TeamCanvasView::new(ui, labels, cx)
            }
        });
        cx.subscribe(&canvas, move |_, _, event: &TeamCanvasEvent, _| {
            events_sub.borrow_mut().push(event.clone());
        })
        .detach();
        canvas_out = Some(canvas.clone());
        SizedCanvasHarness {
            canvas,
            width,
            height,
            visible: true,
        }
    });
    let canvas = canvas_out.expect("canvas created");
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    (harness, canvas, events, vcx)
}

#[test]
fn all_13_child_work_states_map_exhaustively_and_promote_blockers() {
    let expected: [(ChildWorkState, TeamWorkLane, bool); 13] = [
        (
            ChildWorkState::AwaitingApproval,
            TeamWorkLane::Attention,
            false,
        ),
        (
            ChildWorkState::NeedsVerification,
            TeamWorkLane::Attention,
            false,
        ),
        (ChildWorkState::Failed, TeamWorkLane::Problem, false),
        (ChildWorkState::Partial, TeamWorkLane::Problem, false),
        (ChildWorkState::Running, TeamWorkLane::Active, true),
        (ChildWorkState::Verifying, TeamWorkLane::Active, true),
        (ChildWorkState::Stopping, TeamWorkLane::Active, true),
        (ChildWorkState::Retrying, TeamWorkLane::Active, true),
        (ChildWorkState::Queued, TeamWorkLane::Active, false),
        (ChildWorkState::Idle, TeamWorkLane::Idle, false),
        (ChildWorkState::Stopped, TeamWorkLane::History, false),
        (ChildWorkState::Delivered, TeamWorkLane::History, false),
        (ChildWorkState::Completed, TeamWorkLane::History, false),
    ];

    for (state, lane, executing) in expected {
        assert_eq!(classify_work_state(state, false), lane, "{state:?}");
        assert_eq!(is_executing_state(state), executing, "{state:?}");
    }

    // Unresolved blocker promotes Idle / Completed / Delivered / Stopped into Attention.
    for state in [
        ChildWorkState::Idle,
        ChildWorkState::Completed,
        ChildWorkState::Delivered,
        ChildWorkState::Stopped,
    ] {
        assert_eq!(
            classify_work_state(state, true),
            TeamWorkLane::Attention,
            "{state:?} with unresolved blocker must stay visible"
        );
    }
}

#[test]
fn p01_through_p20_projection_matches_fixed_expectations() {
    let cases: Vec<(PScenarioOptions, PScenarioExpectation)> = vec![
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P01",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P02",
                task_id: "t2",
                shown: &["w4"],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Active,
            },
        ),
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P03",
                task_id: "t3",
                shown: &[],
                folded: &[],
                published_aliases: &["pay"],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Done,
            },
        ),
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P04",
                task_id: "t5",
                shown: &[],
                folded: &[],
                published_aliases: &["weather"],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Done,
            },
        ),
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P05",
                task_id: "t6",
                shown: &[],
                folded: &[],
                published_aliases: &["archived"],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Done,
            },
        ),
        (
            PScenarioOptions::default(),
            PScenarioExpectation {
                id: "P06",
                task_id: "t4",
                shown: &["w6"],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Active,
            },
        ),
        (
            PScenarioOptions {
                hide_project: Some("p2"),
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P07",
                task_id: "t4",
                shown: &[],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Hidden,
            },
        ),
        (
            PScenarioOptions {
                wake_w1: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P08",
                task_id: "t1",
                shown: &["w3", "w1", "w2"],
                folded: &[],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                expand_idle: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P09",
                task_id: "t1",
                shown: &["w3", "w2", "w1"],
                folded: &[],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                publish_sheet2: Some(ResultAvailability::Available),
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P10",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &["sheet@2"],
                step_count: 4,
                job_count: 1,
                file_count: 1,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                publish_sheet2: Some(ResultAvailability::Missing),
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P11",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                withhold_result: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P12",
                task_id: "t3",
                shown: &[],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Unavailable,
            },
        ),
        (
            PScenarioOptions {
                repeat_w2: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P13",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                collision_w2: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P14",
                task_id: "t1",
                shown: &["w3"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 2,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                partial_w5: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P15",
                task_id: "t3",
                shown: &["w5"],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Problem,
            },
        ),
        (
            PScenarioOptions {
                with_assists: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P16",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                retire_w2: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P17",
                task_id: "t1",
                shown: &["w3"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 2,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                stale_attempt_sheet2: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P18",
                task_id: "t1",
                shown: &["w3", "w2"],
                folded: &["w1"],
                published_aliases: &[],
                step_count: 4,
                job_count: 1,
                file_count: 0,
                stage: TeamStageKind::Attention,
            },
        ),
        (
            PScenarioOptions {
                hide_project: Some("p1"),
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P19",
                task_id: "t1",
                shown: &[],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Hidden,
            },
        ),
        (
            PScenarioOptions {
                wrong_rev_result: true,
                ..PScenarioOptions::default()
            },
            PScenarioExpectation {
                id: "P20",
                task_id: "t5",
                shown: &[],
                folded: &[],
                published_aliases: &[],
                step_count: 0,
                job_count: 0,
                file_count: 0,
                stage: TeamStageKind::Unavailable,
            },
        ),
    ];

    assert_eq!(cases.len(), 20);
    for (opts, want) in cases {
        let (scene, _fixture_aliases) = build_p_scene(want.task_id, &opts, 1);
        let projected = project_scene(&scene, opts.expand_idle, &[]);
        let shown: Vec<&str> = projected
            .visible_members
            .iter()
            .map(|m| m.node.key.work_id.as_str())
            .collect();
        let folded: Vec<&str> = projected
            .folded_idle
            .iter()
            .map(|m| m.node.key.work_id.as_str())
            .collect();
        let derived_available: Vec<&str> = scene
            .task
            .results
            .iter()
            .filter(|r| r.availability == ResultAvailability::Available)
            .map(|r| match &r.kind {
                TeamResultKind::Conclusion { result_key, .. } => {
                    result_key.as_str()
                }
                TeamResultKind::Receipt { action_key, .. } => {
                    action_key.as_str()
                }
                TeamResultKind::Artifact { proven_version, .. } => {
                    proven_version.as_str()
                }
            })
            .collect();
        assert_eq!(shown, want.shown, "{} shown", want.id);
        assert_eq!(folded, want.folded, "{} folded", want.id);
        assert_eq!(
            derived_available, want.published_aliases,
            "{} results",
            want.id
        );
        assert_eq!(scene.task.step_count, want.step_count, "{} steps", want.id);
        assert_eq!(
            scene.task.active_job_count, want.job_count,
            "{} jobs",
            want.id
        );
        assert_eq!(
            projected.available_file_count, want.file_count,
            "{} files",
            want.id
        );
        assert_eq!(projected.stage, want.stage, "{} stage", want.id);
        // `w9` must never leak into member nodes.
        assert!(
            projected
                .visible_members
                .iter()
                .chain(projected.folded_idle.iter())
                .all(|m| m.node.key.work_id != "w9"),
            "{} must not fold unassigned w9 into task members",
            want.id
        );
        // P16: out-of-order assists sort strictly by (batch, ordinal) and never
        // spawn persistent members.
        if want.id == "P16" {
            let w1 = projected
                .folded_idle
                .iter()
                .find(|m| m.node.key.work_id == "w1")
                .expect("w1 present in P16");
            let ordinals: Vec<u32> =
                w1.node.sorted_assists().iter().map(|a| a.ordinal).collect();
            assert_eq!(ordinals, vec![1, 2]);
        }
    }
}

#[test]
fn s01_through_s12_collection_ownership_and_stale_owner_fault_detection() {
    let traces = s_group_traces();
    assert_eq!(traces.len(), 12);
    for case in &traces {
        let mut st = SnapshotOwnerState::default();
        for &op in case.ops {
            st.apply(op);
        }
        assert_eq!(st.started, case.expected_started, "{} started", case.id);
        assert_eq!(st.applied, case.expected_applied, "{} applied", case.id);
        assert_eq!(
            st.in_flight_owner, case.expected_owner,
            "{} owner",
            case.id
        );
        assert_eq!(
            st.visible_gen, case.expected_visible,
            "{} visible",
            case.id
        );
    }

    // S02 negative fault proof: simulate a buggy naive Finish that clears
    // `in_flight_owner` without checking ownership, and verify it diverges from
    // `SnapshotOwnerState`'s protected `Some(2)` invariant.
    let s02 = traces.iter().find(|t| t.id == "S02").expect("S02");
    let mut guarded = SnapshotOwnerState::default();
    let mut naive_owner: Option<u64> = None;
    for &op in s02.ops {
        guarded.apply(op);
        match op {
            OwnerLifecycleOp::Start(g) | OwnerLifecycleOp::Switch(g) => {
                naive_owner = Some(g);
            }
            OwnerLifecycleOp::Finish(_) | OwnerLifecycleOp::Fail(_) => {
                naive_owner = None; // BUG: ignores owner check!
            }
            _ => {}
        }
    }
    assert_eq!(guarded.in_flight_owner, Some(2));
    assert_ne!(
        naive_owner, guarded.in_flight_owner,
        "S02 must distinguish guarded owner tracking from naive clearing"
    );

    // Lifecycle guard regressions:
    // 1. Older generation rejected within same scope.
    let mut guard = SceneLifecycleGuard::default();
    let (mut s1, _) = build_p_scene("t1", &PScenarioOptions::default(), 5);
    s1.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&s1),
        SceneApplyOutcome::AppliedScopeSwitched
    );
    let mut stale_gen = build_p_scene("t1", &PScenarioOptions::default(), 3).0;
    stale_gen.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&stale_gen),
        SceneApplyOutcome::RejectedStaleGeneration
    );

    // 2. Older access_epoch (epoch 1 after epoch 2) MUST be rejected, never treated as fresh switch.
    let mut older_epoch =
        build_p_scene("t1", &PScenarioOptions::default(), 99).0;
    older_epoch.visibility.access_epoch = 1;
    assert_eq!(
        guard.accept_scene(&older_epoch),
        SceneApplyOutcome::RejectedStaleGeneration
    );

    // 3. Same-generation visible replay after ClearedHidden MUST NOT resurrect hidden scene.
    let mut hidden_g6 = build_p_scene(
        "t1",
        &PScenarioOptions {
            hide_project: Some("p1"),
            ..PScenarioOptions::default()
        },
        6,
    )
    .0;
    hidden_g6.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&hidden_g6),
        SceneApplyOutcome::ClearedHidden
    );
    let mut same_gen_visible =
        build_p_scene("t1", &PScenarioOptions::default(), 6).0;
    same_gen_visible.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&same_gen_visible),
        SceneApplyOutcome::RejectedStaleGeneration
    );
    let mut newer_gen_visible =
        build_p_scene("t1", &PScenarioOptions::default(), 7).0;
    newer_gen_visible.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&newer_gen_visible),
        SceneApplyOutcome::AppliedSameScope
    );

    // 4. Explicit revoke() retains revoked-scope & epoch barrier so late in-flight
    //    snapshots on the revoked scope cannot resurrect it.
    guard.revoke();
    let mut late_revoked =
        build_p_scene("t1", &PScenarioOptions::default(), 10).0;
    late_revoked.visibility.access_epoch = 2;
    assert_eq!(
        guard.accept_scene(&late_revoked),
        SceneApplyOutcome::RejectedStaleGeneration
    );
    let mut reauthorized_epoch3 =
        build_p_scene("t1", &PScenarioOptions::default(), 1).0;
    reauthorized_epoch3.visibility.access_epoch = 3;
    assert_eq!(
        guard.accept_scene(&reauthorized_epoch3),
        SceneApplyOutcome::AppliedScopeSwitched
    );
}

#[test]
fn layout_geometry_matches_responsive_breakpoints_non_overlap_margins_and_edges()
 {
    let cases: [(f32, usize, usize, usize); 12] = [
        (300.0, 0, 1, 0),
        (300.0, 1, 1, 1),
        (359.0, 2, 1, 2),
        (360.0, 2, 2, 1),
        (460.0, 1, 2, 1),
        (400.0, 2, 2, 1),
        (400.0, 5, 2, 3),
        (460.0, 5, 2, 3),
        (760.0, 50, 2, 25),
        (1100.0, 50, 2, 25),
        (320.0, 50, 1, 50),
        (299.0, 5, 1, 5),
    ];

    for (width, count, want_cols, want_rows) in cases {
        assert_eq!(column_capacity(width), want_cols, "width={width}");
        let mut scene = build_many_members_scene(count, 1);
        // Make all members active so exact `count` cards are placed.
        for m in &mut scene.members {
            m.state = ChildWorkState::Running;
        }
        let projected = project_scene(&scene, true, &[]);
        let layout = compute_tree_layout(&projected, width);
        assert_eq!(layout.cols, want_cols, "cols w={width} n={count}");
        assert_eq!(layout.rows, want_rows, "rows w={width} n={count}");

        if count == 0 {
            assert!(
                layout.root.is_none(),
                "0 members must never synthesize a fake tree"
            );
            assert_eq!(layout.children.len(), 0);
            assert_eq!(layout.edges.len(), 0);
            continue;
        }

        let root = layout.root.as_ref().expect("root placed");
        assert_eq!(layout.children.len(), count);
        assert_eq!(layout.edges.len(), count);

        for (i, a) in layout.children.iter().enumerate() {
            assert!(
                a.rect.x >= SIDE_MARGIN_PX - 1e-3
                    && a.rect.right() <= width - SIDE_MARGIN_PX + 1e-3,
                "card {i} out of side margins at w={width}: {:?}",
                a.rect
            );
            for b in &layout.children[..i] {
                let separated = (a.rect.x - b.rect.x).abs()
                    >= layout.card_width - 1e-3
                    || (a.rect.y - b.rect.y).abs() >= CARD_HEIGHT_PX - 1e-3;
                assert!(
                    separated,
                    "overlap at w={width} n={count}: {:?} vs {:?}",
                    a.rect, b.rect
                );
            }
        }

        // Verify semantic parent edges originate from Root and never pass
        // through upper-row cards' interior bounds.
        let root_bottom_x = root.rect.center_x();
        let root_bottom_y = root.rect.bottom();
        for (edge, child) in layout.edges.iter().zip(&layout.children) {
            let p0 = edge.segments[0].p0;
            assert!((p0.x - root_bottom_x).abs() < 1e-3);
            assert!((p0.y - root_bottom_y).abs() < 1e-3);
            let end = edge.segments.last().unwrap().p3;
            if want_cols == 2 && count > 1 {
                assert!(
                    (f32::mul_add(width, -0.5, root_bottom_x)).abs() < 1e-3
                );
                let inner_x = if child.col == 0 {
                    child.rect.right()
                } else {
                    child.rect.x
                };
                assert!(((inner_x - root_bottom_x).abs() - 14.0).abs() < 1e-3);
                assert_eq!(
                    end,
                    CanvasPoint::new(inner_x, child.rect.center_y())
                );
                for seg in &edge.segments {
                    let bounds = seg.bounds();
                    assert!(bounds.x >= root_bottom_x - 14.0 - 1e-3);
                    assert!(bounds.right() <= root_bottom_x + 14.0 + 1e-3);
                }
            } else if child.row >= 1 {
                assert!(
                    edge.uses_side_bus,
                    "row>=1 edge must route along side bus, never across upper cards"
                );
                let vertical_seg = edge.segments[1];
                assert!(
                    vertical_seg.p0.x < SIDE_MARGIN_PX
                        && vertical_seg.p3.x < SIDE_MARGIN_PX,
                    "vertical bus spine must stay strictly left of all cards"
                );
            } else {
                assert_eq!(end, CanvasPoint::new(root_bottom_x, child.rect.y));
            }
        }
    }

    // Viewport culling must keep an edge whose bounding box crosses the
    // viewport even when BOTH root (top) and target card (bottom) are off-screen.
    let mut scene50 = build_many_members_scene(50, 1);
    for m in &mut scene50.members {
        m.state = ChildWorkState::Running;
    }
    let projected50 = project_scene(&scene50, true, &[]);
    let layout50 = compute_tree_layout(&projected50, 760.0);
    let mid_cam = TeamCanvasCamera {
        pan_x: 0.0,
        pan_y: -600.0,
        zoom: 1.0,
        user_adjusted: true,
    };
    let vis = compute_visibility_plan(&layout50, &mid_cam, 760.0, 320.0);
    assert!(!vis.show_root, "root should be culled above viewport");
    assert!(
        vis.visible_child_indices.len() < 20,
        "most of the 50 nodes must be culled: {}",
        vis.visible_child_indices.len()
    );
    // The deepest row's edge (index 49) starts at root y=80 (above vp y=600)
    // and ends at row 24 y=2848 (below vp y=920), so BOTH endpoints are
    // off-screen, yet its bus spine crosses y=600..920 and MUST NOT be culled!
    assert!(
        vis.visible_edge_indices.contains(&49),
        "viewport-crossing edge with both endpoints off-screen must stay visible"
    );
    assert!(
        vis.offscreen_active_count > 0,
        "off-screen active members must be counted for local Locate cue"
    );
}

#[test]
fn camera_zoom_anchor_and_inverse_transform_within_one_logical_pixel() {
    let origin = CanvasPoint::new(23.0, 41.0);
    let cursor = CanvasPoint::new(197.0, 163.0);
    for target_zoom in [0.75_f32, 1.0, 1.5] {
        let mut cam = TeamCanvasCamera {
            pan_x: -57.0,
            pan_y: -31.0,
            zoom: 1.0,
            user_adjusted: false,
        };
        let world_before = cam.screen_to_world(cursor, origin);
        cam.zoom_at(cursor, origin, target_zoom);
        assert!(cam.user_adjusted);
        let screen_after = cam.world_to_screen(world_before, origin);
        assert!(
            (screen_after.x - cursor.x).abs() <= 1e-4
                && (screen_after.y - cursor.y).abs() <= 1e-4,
            "cursor anchor drifted at zoom={target_zoom}: {screen_after:?} vs {cursor:?}"
        );
        let world_after = cam.screen_to_world(cursor, origin);
        assert!(
            (world_after.x - world_before.x).abs() <= 1e-4
                && (world_after.y - world_before.y).abs() <= 1e-4,
            "inverse transform drifted at zoom={target_zoom}"
        );
    }

    // Unified hit-test matches screen rect under non-unit zoom & pan.
    let (scene, _) = build_p_scene("t1", &PScenarioOptions::default(), 1);
    let projected = project_scene(&scene, false, &[]);
    let layout = compute_tree_layout(&projected, 640.0);
    let mut cam = TeamCanvasCamera::default();
    cam.pan_by(34.0, -18.0);
    cam.zoom_at(CanvasPoint::new(200.0, 180.0), origin, 1.5);
    for child in &layout.children {
        let sr = cam.world_rect_to_screen(child.rect, origin);
        let center = CanvasPoint::new(sr.center_x(), sr.center_y());
        assert_eq!(
            hit_test_screen(&layout, &cam, center, origin),
            Some(child.id.clone()),
            "hit-test must match rendered rect for {:?}",
            child.id
        );
    }
}

#[gpui::test]
fn team_canvas_v01_scales_narrow_wide_duplicate_titles_and_fileless_outcomes(
    cx: &mut TestAppContext,
) {
    // 1. 0-member fileless accepted conclusion (weather check P04): NO fake tree,
    //    0 files, shows conclusion cleanly.
    let (_h, canvas, events, vcx) =
        open_canvas_window(cx, 640.0, 480.0, false, TeamCanvasLabels::zh_cn());
    let (weather, _) = build_p_scene("t5", &PScenarioOptions::default(), 1);
    canvas.update(vcx, |view, cx| {
        view.sync_scene(weather, cx);
    });
    assert!(settle_frames(vcx, 8));
    assert!(
        vcx.debug_bounds("team-canvas-summary-stage").is_some(),
        "0-member concluded task must render summary stage, not a fake tree"
    );
    assert!(
        vcx.debug_bounds("team-node-root").is_none(),
        "0-member task must not draw a fake root tree"
    );

    // 2. Unassigned task (0 members, created before assignment): shows unassigned card.
    let unassigned = TeamCanvasScene {
        visibility: default_scope(8),
        generation: 1,
        view_key: "team:unassigned-task".to_owned(),
        root_label: "主助理".to_owned(),
        root_status: "待分配".to_owned(),
        task: TeamTaskSummary {
            task_key: Some(TaskKey::new("r1", "t-unassigned")),
            project: None,
            title: "新建待分配任务".to_owned(),
            acceptance: TaskAcceptanceState::Open,
            unassigned_task: true,
            results: vec![TeamResultItem {
                kind: TeamResultKind::Conclusion {
                    result_key: "pending".to_owned(),
                    summary: None,
                    as_of: None,
                },
                availability: ResultAvailability::Unverified,
            }],
            step_count: 0,
            active_job_count: 0,
            unassigned_works: Vec::new(),
        },
        members: Vec::new(),
        hidden: false,
    };
    canvas.update(vcx, |view, cx| {
        view.sync_scene(unassigned, cx);
    });
    assert!(settle_frames(vcx, 8));
    assert!(
        vcx.debug_bounds("team-canvas-unassigned-task").is_some(),
        "unassigned task must display explicit unassigned notice"
    );

    // 3. Duplicate-title members with distinct WorkKeys must be disambiguated
    //    in projected titles, distinct painted bounds, and click selection (`V01`).
    let mut dup = build_duplicate_title_scene(1);
    dup.visibility = default_scope(9);
    let projected_dup = project_scene(&dup, false, &[]);
    assert!(
        projected_dup
            .visible_members
            .iter()
            .any(|m| m.disambiguated_title.contains("ha-001")),
        "first duplicate-title member must append short-ID ha-001"
    );
    assert!(
        projected_dup
            .visible_members
            .iter()
            .any(|m| m.disambiguated_title.contains("ta-002")),
        "second duplicate-title member must append short-ID ta-002"
    );
    canvas.update(vcx, |view, cx| {
        view.sync_scene(dup, cx);
    });
    assert!(settle_frames(vcx, 8));
    let alpha_bounds = vcx
        .debug_bounds("team-node-member-work-alpha-001")
        .expect("work-alpha-001 painted");
    let beta_bounds = vcx
        .debug_bounds("team-node-member-work-beta-002")
        .expect("work-beta-002 painted");
    assert_ne!(alpha_bounds, beta_bounds);
    events.borrow_mut().clear();
    vcx.simulate_click(alpha_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 4));
    vcx.simulate_click(beta_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 4));
    assert!(
        events
            .borrow()
            .contains(&TeamCanvasEvent::SelectMember(WorkKey::new(
                "r1",
                "work-alpha-001"
            ))),
        "clicking first duplicate-title card selects work-alpha-001"
    );
    assert!(
        events
            .borrow()
            .contains(&TeamCanvasEvent::SelectMember(WorkKey::new(
                "r1",
                "work-beta-002"
            ))),
        "clicking second duplicate-title card selects work-beta-002"
    );

    // 4. Narrow (359px -> 1 col) vs Wide (900px -> 2 cols) layout breakpoints.
    let (_h_narrow, c_narrow, _, vcx_narrow) =
        open_canvas_window(cx, 359.0, 480.0, false, TeamCanvasLabels::en_us());
    let mut s4 = build_many_members_scene(4, 1);
    for m in &mut s4.members {
        m.state = ChildWorkState::Running;
    }
    c_narrow.update(vcx_narrow, |view, cx| {
        view.sync_scene(s4.clone(), cx);
    });
    assert!(settle_frames(vcx_narrow, 8));
    c_narrow.read_with(&*vcx_narrow, |view, _| {
        let layout = view.current_layout().expect("narrow layout");
        assert_eq!(layout.cols, 1, "359px container must stay single-column");
    });

    let (_h_wide, c_wide, _, vcx_wide) =
        open_canvas_window(cx, 900.0, 560.0, false, TeamCanvasLabels::en_us());
    c_wide.update(vcx_wide, |view, cx| {
        view.sync_scene(s4, cx);
    });
    assert!(settle_frames(vcx_wide, 8));
    c_wide.read_with(&*vcx_wide, |view, _| {
        let layout = view.current_layout().expect("wide layout");
        assert_eq!(layout.cols, 2, "900px container must use 2 columns");
    });
}

#[gpui::test]
fn team_canvas_v02_idle_collapse_expand_wake_replacement_and_revocation(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, events, vcx) =
        open_canvas_window(cx, 720.0, 520.0, false, TeamCanvasLabels::zh_cn());
    let (p01, _) = build_p_scene("t1", &PScenarioOptions::default(), 1);
    canvas.update(vcx, |view, cx| {
        view.sync_scene(p01, cx);
    });
    assert!(settle_frames(vcx, 8));

    // P01: w3 (Attention) & w2 (Active) visible; w1 (Idle) folded in cluster.
    assert!(vcx.debug_bounds("team-node-member-w3").is_some());
    assert!(vcx.debug_bounds("team-node-member-w2").is_some());
    assert!(vcx.debug_bounds("team-node-member-w1").is_none());
    let idle_bounds = vcx
        .debug_bounds("team-node-idle-cluster")
        .expect("idle cluster must be rendered for w1");

    // Click idle cluster -> expands w1 with zero duplicates and removes cluster.
    vcx.simulate_click(idle_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 8));
    assert!(vcx.debug_bounds("team-node-member-w1").is_some());
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_none());
    assert!(
        events
            .borrow()
            .contains(&TeamCanvasEvent::ToggleIdleGroup { expanded: true })
    );

    // Fold back, then wake w1 to Running -> w1 moves out of idle cluster automatically!
    canvas.update(vcx, |view, cx| {
        view.toggle_idle_group(cx);
    });
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_some());

    let (woke, _) = build_p_scene(
        "t1",
        &PScenarioOptions {
            wake_w1: true,
            ..PScenarioOptions::default()
        },
        2,
    );
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(woke, cx),
            SceneApplyOutcome::AppliedSameScope
        );
    });
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-node-member-w1").is_some());
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_none());

    // Select w2 (opens read-only detail), then replace w2 with w10 (SAME member count!).
    let w2_bounds = vcx.debug_bounds("team-node-member-w2").expect("w2 bounds");
    vcx.simulate_click(w2_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_some());

    let mut replaced = build_p_scene("t1", &PScenarioOptions::default(), 3).0;
    replaced.members.retain(|m| m.key.work_id != "w2");
    replaced
        .members
        .push(member("w10", "新接手成员", ChildWorkState::Running));
    canvas.update(vcx, |view, cx| {
        view.sync_scene(replaced, cx);
    });
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-node-member-w10").is_some());
    assert!(vcx.debug_bounds("team-node-member-w2").is_none());
    assert!(
        vcx.debug_bounds("team-canvas-detail-panel").is_none(),
        "replaced member's stale detail panel must close cleanly"
    );

    // Open w3 detail, then revoke scope -> clears everything immediately;
    // late older generation MUST NOT resurrect w3 detail!
    let w3_bounds = vcx.debug_bounds("team-node-member-w3").expect("w3 bounds");
    vcx.simulate_click(w3_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_some());

    let (hidden_gen4, _) = build_p_scene(
        "t1",
        &PScenarioOptions {
            hide_project: Some("p1"),
            ..PScenarioOptions::default()
        },
        4,
    );
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(hidden_gen4, cx),
            SceneApplyOutcome::ClearedHidden
        );
    });
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-canvas-hidden").is_some());
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_none());

    let (late_gen2, _) = build_p_scene("t1", &PScenarioOptions::default(), 2);
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(late_gen2, cx),
            SceneApplyOutcome::RejectedStaleGeneration
        );
        assert!(view.detail_open().is_none());
    });
    assert!(settle_frames(vcx, 4));
    assert!(
        vcx.debug_bounds("team-canvas-hidden").is_some(),
        "stale generation must never resurrect hidden/revoked scene"
    );

    // Same-generation visible replay after ClearedHidden (gen 4) MUST NOT resurrect.
    let (same_gen4_visible, _) =
        build_p_scene("t1", &PScenarioOptions::default(), 4);
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(same_gen4_visible, cx),
            SceneApplyOutcome::RejectedStaleGeneration
        );
    });
    assert!(settle_frames(vcx, 4));
    assert!(vcx.debug_bounds("team-canvas-hidden").is_some());

    // Newer generation (gen 5) unhides and auto-fits cleanly; detail_available=false
    // closes open detail both on click and on scene update.
    let (mut unhidden_gen5, _) =
        build_p_scene("t1", &PScenarioOptions::default(), 5);
    for m in &mut unhidden_gen5.members {
        if m.key.work_id == "w2" {
            m.detail_available = false;
        }
    }
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(unhidden_gen5, cx),
            SceneApplyOutcome::AppliedSameScope
        );
    });
    assert!(settle_frames(vcx, 6));
    let w3_again = vcx
        .debug_bounds("team-node-member-w3")
        .expect("w3 unhidden");
    vcx.simulate_click(w3_again.center(), Modifiers::none());
    assert!(settle_frames(vcx, 4));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_some());

    // Clicking w2 (detail_available=false) MUST close w3's detail panel!
    let w2_no_detail =
        vcx.debug_bounds("team-node-member-w2").expect("w2 visible");
    vcx.simulate_click(w2_no_detail.center(), Modifiers::none());
    assert!(settle_frames(vcx, 4));
    assert!(
        vcx.debug_bounds("team-canvas-detail-panel").is_none(),
        "selecting a member with detail_available=false must close stale detail strip"
    );

    // Re-open w3 detail, then revoke_scope() -> late snapshot on revoked scope
    // MUST be rejected (no resurrection!).
    vcx.simulate_click(w3_again.center(), Modifiers::none());
    assert!(settle_frames(vcx, 4));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_some());
    canvas.update(vcx, |view, cx| {
        view.revoke_scope(cx);
    });
    assert!(settle_frames(vcx, 4));
    assert!(vcx.debug_bounds("team-canvas-empty").is_some());
    let (late_after_revoke, _) =
        build_p_scene("t1", &PScenarioOptions::default(), 99);
    canvas.update(vcx, |view, cx| {
        assert_eq!(
            view.sync_scene(late_after_revoke, cx),
            SceneApplyOutcome::RejectedStaleGeneration
        );
    });
    assert!(settle_frames(vcx, 4));
    assert!(
        vcx.debug_bounds("team-canvas-empty").is_some(),
        "late snapshot after revoke_scope must never resurrect revoked scope"
    );
}

#[gpui::test]
fn team_canvas_v03_cursor_zoom_drag_suppresses_click_and_hit_test_matches(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, events, vcx) =
        open_canvas_window(cx, 760.0, 520.0, false, TeamCanvasLabels::zh_cn());
    let (p01, _) = build_p_scene("t1", &PScenarioOptions::default(), 1);
    canvas.update(vcx, |view, cx| {
        view.sync_scene(p01, cx);
    });
    assert!(settle_frames(vcx, 8));

    let vp = vcx
        .debug_bounds("team-canvas-viewport")
        .expect("viewport bounds");
    let anchor_cursor = point(vp.origin.x + px(260.), vp.origin.y + px(190.));
    let origin =
        CanvasPoint::new(f32::from(vp.origin.x), f32::from(vp.origin.y));
    let cursor_pt = CanvasPoint::new(
        f32::from(anchor_cursor.x),
        f32::from(anchor_cursor.y),
    );

    // Wheel zoom at anchor cursor keeps world point within <= 1 logical px.
    let world_before = canvas.read_with(&*vcx, |view, _| {
        view.camera().screen_to_world(cursor_pt, origin)
    });
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: anchor_cursor,
                delta: ScrollDelta::Lines(point(0.0, 2.0)),
                ..Default::default()
            }),
            cx,
        );
    });
    assert!(settle_frames(vcx, 6));
    canvas.read_with(&*vcx, |view, _| {
        assert!(view.camera().zoom > 1.0, "positive wheel must zoom in");
        let screen_after = view.camera().world_to_screen(world_before, origin);
        assert!(
            (screen_after.x - cursor_pt.x).abs() <= 1.0
                && (screen_after.y - cursor_pt.y).abs() <= 1.0,
            "wheel cursor anchor error exceeded 1px: {screen_after:?} vs {cursor_pt:?}"
        );
    });

    // Hit-test matches actual rendered GPUI bounds of w3 after zoom.
    let w3_bounds = vcx
        .debug_bounds("team-node-member-w3")
        .expect("w3 rendered bounds");
    let w3_center = CanvasPoint::new(
        f32::from(w3_bounds.center().x),
        f32::from(w3_bounds.center().y),
    );
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(
            view.hit_test_at(w3_center),
            Some(TeamNodeId::Member(WorkKey::new("r1", "w3")))
        );
    });

    // Drag across viewport starting on w3 (>4px) must pan AND suppress click!
    events.borrow_mut().clear();
    let drag_start = w3_bounds.center();
    let drag_end = point(drag_start.x + px(48.), drag_start.y + px(28.));
    let pan_before = canvas
        .read_with(&*vcx, |view, _| (view.camera().pan_x, view.camera().pan_y));
    vcx.simulate_mouse_down(drag_start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(
        drag_end,
        Some(MouseButton::Left),
        Modifiers::none(),
    );
    vcx.simulate_mouse_up(drag_end, MouseButton::Left, Modifiers::none());
    assert!(settle_frames(vcx, 6));

    let pan_after = canvas.read_with(&*vcx, |view, _| {
        assert!(
            view.selected().is_none(),
            "dragging >4px must suppress accidental node click"
        );
        (view.camera().pan_x, view.camera().pan_y)
    });
    assert!(
        (pan_after.0 - pan_before.0 - 48.0).abs() <= 1.0
            && (pan_after.1 - pan_before.1 - 28.0).abs() <= 1.0,
        "drag delta must translate camera pan: before={pan_before:?} after={pan_after:?}"
    );
    assert!(
        events
            .borrow()
            .iter()
            .all(|e| !matches!(e, TeamCanvasEvent::SelectMember(_))),
        "suppressed drag must emit zero SelectMember events"
    );

    // Reset button restores default camera (0, 0, 1.0).
    canvas.update(vcx, |view, cx| {
        view.reset_camera(cx);
    });
    assert!(settle_frames(vcx, 4));
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.camera().pan_x, 0.0);
        assert_eq!(view.camera().pan_y, 0.0);
        assert_eq!(view.camera().zoom, 1.0);
        assert!(!view.camera().user_adjusted);
    });
}

#[gpui::test]
fn team_canvas_v04_manual_camera_pinned_offscreen_locate_and_detail_back(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, events, vcx) =
        open_canvas_window(cx, 760.0, 500.0, false, TeamCanvasLabels::zh_cn());
    let (p16, _) = build_p_scene(
        "t1",
        &PScenarioOptions {
            with_assists: true,
            ..PScenarioOptions::default()
        },
        1,
    );
    canvas.update(vcx, |view, cx| {
        view.sync_scene(p16, cx);
    });
    assert!(settle_frames(vcx, 8));

    // User manually pans far away with two realistic in-viewport drags so
    // active nodes move off-screen.
    let vp = vcx.debug_bounds("team-canvas-viewport").expect("viewport");
    let drag_from = point(vp.right() - px(24.), vp.bottom() - px(24.));
    let drag_to = point(vp.left() + px(24.), vp.top() + px(24.));
    for _ in 0..2 {
        vcx.simulate_mouse_down(
            drag_from,
            MouseButton::Left,
            Modifiers::none(),
        );
        vcx.simulate_mouse_move(
            drag_to,
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(drag_to, MouseButton::Left, Modifiers::none());
        assert!(settle_frames(vcx, 4));
    }
    let manual_cam = canvas.read_with(&*vcx, |view, _| view.camera());
    assert!(manual_cam.user_adjusted);

    // New active member arrives -> camera MUST NOT jump back automatically!
    let mut updated = build_p_scene(
        "t1",
        &PScenarioOptions {
            with_assists: true,
            ..PScenarioOptions::default()
        },
        2,
    )
    .0;
    updated.members.push(member(
        "w-new",
        "新增活跃成员",
        ChildWorkState::Running,
    ));
    canvas.update(vcx, |view, cx| {
        view.sync_scene(updated, cx);
    });
    assert!(settle_frames(vcx, 6));
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(
            view.camera(),
            manual_cam,
            "incoming activity must NEVER hijack a manually adjusted camera"
        );
        assert!(
            view.last_cull_stats().offscreen_active_count > 0,
            "off-screen active members must trigger local Locate cue"
        );
    });

    // Clicking Locate brings active members back into viewport locally.
    canvas.update(vcx, |view, cx| {
        view.locate_offscreen_activity(cx);
    });
    assert!(settle_frames(vcx, 6));
    assert!(
        events
            .borrow()
            .contains(&TeamCanvasEvent::LocateOffscreenActivity)
    );
    assert!(vcx.debug_bounds("team-node-member-w3").is_some());

    // Expand idle, open w1 detail (verifies sorted ephemeral assists), then
    // click Back -> restores exact camera, selection, and expanded state.
    canvas.update(vcx, |view, cx| {
        view.toggle_idle_group(cx);
    });
    assert!(settle_frames(vcx, 6));
    let cam_before_detail = canvas.read_with(&*vcx, |view, _| view.camera());
    let w1_bounds = vcx
        .debug_bounds("team-node-member-w1")
        .expect("expanded w1 bounds");
    vcx.simulate_click(w1_bounds.center(), Modifiers::none());
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_some());
    assert!(
        vcx.debug_bounds("team-canvas-detail-assists").is_some(),
        "R6 ephemeral assists must render read-only inside owning parent detail"
    );

    canvas.update(vcx, |view, cx| {
        view.close_detail(cx);
    });
    assert!(settle_frames(vcx, 6));
    assert!(vcx.debug_bounds("team-canvas-detail-panel").is_none());
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.camera(), cam_before_detail);
        assert!(view.idle_expanded());
        assert_eq!(
            view.selected(),
            Some(&TeamNodeId::Member(WorkKey::new("r1", "w1")))
        );
    });
}

#[gpui::test]
fn team_canvas_v05_zero_animation_frames_at_rest_and_dark_theme(
    cx: &mut TestAppContext,
) {
    for dark in [false, true] {
        let (_h, canvas, _events, vcx) = open_canvas_window(
            cx,
            820.0,
            560.0,
            dark,
            TeamCanvasLabels::zh_cn(),
        );
        let (p01, _) = build_p_scene("t1", &PScenarioOptions::default(), 1);
        canvas.update(vcx, |view, cx| {
            assert_eq!(
                view.theme().motion_policy(),
                MotionPolicy::Full,
                "verify zero idle frames even under MotionPolicy::Full"
            );
            view.sync_scene(p01, cx);
        });
        assert!(
            settle_frames(vcx, 16),
            "team canvas with running & attention members must settle cleanly"
        );
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        assert_eq!(
            vcx.update(Window::simulate_next_frame),
            0,
            "stationary team canvas (dark={dark}) must schedule 0 self-driven animation frames"
        );

        // Revoking scope also stays at 0 frames and leaves empty state.
        canvas.update(vcx, |view, cx| {
            view.revoke_scope(cx);
        });
        assert!(settle_frames(vcx, 8));
        assert!(vcx.debug_bounds("team-canvas-empty").is_some());
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(500));
        assert_eq!(vcx.update(Window::simulate_next_frame), 0);
    }
}

#[gpui::test]
fn team_canvas_v06_50_node_culling_keeps_crossing_edges_and_renders_cleanly(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, _events, vcx) =
        open_canvas_window(cx, 760.0, 440.0, false, TeamCanvasLabels::zh_cn());
    let mut scene50 = build_many_members_scene(50, 1);
    for m in &mut scene50.members {
        m.state = ChildWorkState::Running;
    }
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene50, cx);
    });
    assert!(settle_frames(vcx, 8));
    // After initial viewport measurement, reset to 1.0x zoom and pan into the
    // middle of the 50-node tree using in-viewport drags.
    canvas.update(vcx, |view, cx| {
        view.reset_camera(cx);
    });
    assert!(settle_frames(vcx, 6));

    // Pan down so root is above viewport and lower rows are below viewport.
    let vp = vcx
        .debug_bounds("team-canvas-viewport")
        .expect("viewport bounds");
    let start = point(vp.center().x, vp.bottom() - px(24.));
    let end = point(vp.center().x, vp.top() + px(24.));
    for _ in 0..2 {
        vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
        vcx.simulate_mouse_move(
            end,
            Some(MouseButton::Left),
            Modifiers::none(),
        );
        vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
        assert!(settle_frames(vcx, 6));
    }

    canvas.read_with(&*vcx, |view, _| {
        let stats = view.last_cull_stats();
        assert_eq!(stats.total_nodes, 51, "1 root + 50 members");
        assert!(
            stats.rendered_nodes < 25,
            "viewport culling must skip off-screen cards: {stats:?}"
        );
        assert!(
            stats.rendered_edges > stats.rendered_nodes,
            "crossing edges from off-screen lower rows must still paint: {stats:?}"
        );
        assert!(
            stats.offscreen_active_count > 0,
            "off-screen active members must be tracked"
        );
    });
}

#[gpui::test]
fn team_focus_threshold(cx: &mut TestAppContext) {
    let (_h, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        720.,
        520.,
        false,
        TeamCanvasLabels::zh_cn(),
        true,
    );
    for (generation, count) in [0, 1, 2, 3, 2, 20, 3].into_iter().enumerate() {
        let mut scene = build_many_members_scene(count, generation as u64 + 1);
        for node in &mut scene.members {
            node.state = ChildWorkState::Idle;
            node.has_unresolved_blocker = false;
        }
        if count == 2 {
            scene.members.push(scene.members[0].clone());
        }
        canvas.update(vcx, |view, cx| {
            view.sync_scene(scene, cx);
            let nodes = view.current_layout().unwrap().children;
            if count >= 3 {
                assert_eq!(nodes.len(), 1);
                assert_eq!(nodes[0].id, TeamNodeId::IdleCluster);
            } else {
                assert_eq!(nodes.len(), count);
                assert!(
                    nodes.iter().all(|n| matches!(n.id, TeamNodeId::Member(_)))
                );
            }
        });
    }
    assert!(settle_frames(vcx, 16));
    assert_eq!(vcx.update(Window::simulate_next_frame), 0);
}

#[gpui::test]
fn team_session_canvas_keeps_final_activity_after_rapid_updates(
    cx: &mut TestAppContext,
) {
    use ChildWorkState::{Idle, Running};
    use SceneApplyOutcome::{
        AppliedSameScope, AppliedScopeSwitched, RejectedStaleGeneration,
    };

    let (_h, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        720.,
        520.,
        false,
        TeamCanvasLabels::zh_cn(),
        true,
    );
    let mut scene = build_many_members_scene(0, 1);
    scene.members = ["a", "b", "c"].map(|id| member(id, id, Idle)).to_vec();
    let active_key = scene.members[0].key.clone();
    canvas.update(vcx, |view, cx| {
        assert_eq!(view.sync_scene(scene.clone(), cx), AppliedScopeSwitched);
        assert_eq!(
            view.current_layout().unwrap().children[0].id,
            TeamNodeId::IdleCluster
        );
        let expired = scene.clone();
        for state in [Running, Idle, Running] {
            scene.members[0].state = state;
            scene.generation += 1;
            assert_eq!(view.sync_scene(scene.clone(), cx), AppliedSameScope);
        }
        assert_eq!(view.sync_scene(expired, cx), RejectedStaleGeneration);
        let nodes = view.current_layout().unwrap().children;
        assert_eq!(nodes.len(), 3);
        assert_eq!(nodes[0].id, TeamNodeId::Member(active_key));
        assert_eq!(nodes[0].lane, Some(TeamWorkLane::Active));
        assert!(nodes.iter().all(|n| n.id != TeamNodeId::IdleCluster));
    });
    assert!(settle_frames(vcx, 8));
    assert!(vcx.debug_bounds("team-node-member-a").is_some());
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_none());
}

#[gpui::test]
fn team_session_canvas_stops_hidden_frames_and_restores_manual_camera(
    cx: &mut TestAppContext,
) {
    let (harness, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        720.,
        520.,
        false,
        TeamCanvasLabels::zh_cn(),
        true,
    );
    let mut scene = build_many_members_scene(0, 1);
    scene.members = ["a", "b", "c"]
        .map(|id| member(id, id, ChildWorkState::Idle))
        .to_vec();
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene, cx);
        view.camera.pan_by(12., 18.);
        view.zoom_by_factor(1.1, cx);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_some());
    let manual_camera = canvas.read_with(&*vcx, |view, _| view.camera());
    assert!(manual_camera.user_adjusted);

    // Present the pending visible frame and hide the canvas in one update.
    // GPUI flushes notifications by drawing dirty test windows at its end.
    let visible_callbacks = vcx.update(|window, cx| {
        let callbacks = window.simulate_next_frame(cx);
        harness.update(cx, |harness, cx| {
            harness.visible = false;
            cx.notify();
        });
        callbacks
    });
    assert!(visible_callbacks > 0);
    for frame in 1..=10 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(16));
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            vcx.update(Window::simulate_next_frame),
            0,
            "hidden frame {frame} scheduled a callback"
        );
        assert!(vcx.debug_bounds("team-canvas-root").is_none());
    }

    harness.update(vcx, |harness, cx| {
        harness.visible = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(vcx.debug_bounds("team-node-idle-cluster").is_some());
    assert!(vcx.update(Window::simulate_next_frame) > 0);
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.camera(), manual_camera);
    });
}

#[gpui::test]
fn team_focus_new_group_and_reactivated_selection(cx: &mut TestAppContext) {
    use ChildWorkState::{Completed, Idle, Running};
    let (_h, canvas, _, vcx) =
        open_canvas_window(cx, 720., 520., false, TeamCanvasLabels::zh_cn());
    let mut scene = build_many_members_scene(0, 1);
    scene.members = vec![
        member("a", "a", Completed),
        member("b", "b", Idle),
        member("c", "c", Idle),
        member("d", "d", Idle),
    ];
    let selected = TeamNodeId::Member(scene.members[0].key.clone());
    canvas.update(vcx, |view, cx| {
        view.session_members = true;
        view.sync_scene(scene.clone(), cx);
        view.toggle_idle_group(cx);
        view.selected = Some(selected.clone());
        scene.members[0].state = Running;
        scene.generation += 1;
        view.sync_scene(scene.clone(), cx);
        assert!(view.idle_expanded());
        let nodes = view.current_layout().unwrap().children;
        assert_eq!(nodes.len(), 4);
        assert!(nodes.iter().all(|n| n.id != TeamNodeId::IdleCluster));
        assert_eq!(nodes[0].id, selected);
        view.toggle_idle_group(cx);
        assert_eq!(view.selected(), Some(&selected));
        assert_eq!(view.current_layout().unwrap().children.len(), 2);
        view.toggle_idle_group(cx);
        scene.members[1].state = Running;
        scene.generation += 1;
        view.sync_scene(scene.clone(), cx);
        assert!(!view.idle_expanded());
        assert_eq!(view.current_layout().unwrap().children.len(), 4);
        scene.members[1].state = Idle;
        scene.generation += 1;
        view.sync_scene(scene, cx);
        assert_eq!(view.selected(), Some(&selected));
        assert_eq!(view.current_layout().unwrap().children.len(), 2);
    });
}

#[gpui::test]
fn team_focus_group_motion_stops_and_respects_reduced_motion(
    cx: &mut TestAppContext,
) {
    for reduced in [false, true] {
        let (_h, canvas, _, vcx) = open_canvas_window(
            cx,
            720.,
            520.,
            false,
            TeamCanvasLabels::zh_cn(),
        );
        vcx.update(|_, cx| cx.set_reduce_motion(reduced));
        let mut scene = build_many_members_scene(0, 1);
        scene.members = ["a", "b", "c"]
            .map(|id| member(id, id, ChildWorkState::Idle))
            .to_vec();
        canvas.update(vcx, |view, cx| {
            view.session_members = true;
            view.sync_scene(scene.clone(), cx);
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("team-node-idle-cluster").is_some());
        assert_eq!(vcx.update(Window::simulate_next_frame) > 0, !reduced);
        vcx.executor().advance_clock(
            flowy_ui::motion::FAST + std::time::Duration::from_millis(1),
        );
        scene.generation += 1;
        canvas.update(vcx, |view, cx| {
            view.sync_scene(scene, cx);
        });
        assert!(settle_frames(vcx, 3));
        assert_eq!(vcx.update(Window::simulate_next_frame), 0);
        let toggle = vcx.debug_bounds("team-canvas-fold-idle").expect("toggle");
        vcx.simulate_click(toggle.center(), Modifiers::none());
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(canvas.read_with(&*vcx, |view, _| view.idle_expanded()));
        vcx.executor()
            .advance_clock(flowy_ui::motion::FAST_FADE / 2);
        assert_eq!(vcx.update(Window::simulate_next_frame) > 0, !reduced);
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(vcx.debug_bounds("team-canvas-fold-idle"), Some(toggle));
        vcx.simulate_click(toggle.center(), Modifiers::none());
        assert!(!canvas.read_with(&*vcx, |view, _| view.idle_expanded()));
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        vcx.executor().advance_clock(
            flowy_ui::motion::FAST + std::time::Duration::from_millis(1),
        );
        assert!(settle_frames(vcx, 4));
        assert!(vcx.debug_bounds("team-node-idle-cluster").is_some());
        assert_eq!(vcx.update(Window::simulate_next_frame), 0);
    }
}

#[gpui::test]
fn team_focus_history_cluster(cx: &mut TestAppContext) {
    use ChildWorkState::*;
    let (_h, canvas, _, vcx) =
        open_canvas_window(cx, 720., 520., true, TeamCanvasLabels::en_us());
    let mut scene = build_many_members_scene(0, 1);
    scene.members = vec![
        member("a", "same", Completed),
        member("b", "same", Stopped),
        member("c", "same", Delivered),
    ];
    let selected = TeamNodeId::Member(scene.members[0].key.clone());
    canvas.update(vcx, |view, cx| {
        view.session_members = true;
        view.sync_scene(scene.clone(), cx);
        assert_eq!(view.current_layout().unwrap().children.len(), 1);
        view.toggle_idle_group(cx);
        view.selected = Some(selected.clone());
        scene.generation += 1;
        view.sync_scene(scene.clone(), cx);
        assert!(view.idle_expanded());
        assert_eq!(view.current_layout().unwrap().children.len(), 3);
        view.toggle_idle_group(cx);
        assert_eq!(view.selected(), Some(&TeamNodeId::IdleCluster));
        view.toggle_idle_group(cx);
        assert_eq!(view.selected(), Some(&selected));
        view.toggle_idle_group(cx);
        scene.members[0].state = Running;
        scene.generation += 1;
        view.sync_scene(scene.clone(), cx);
        assert_eq!(view.selected(), Some(&selected));
        assert_eq!(view.current_layout().unwrap().children.len(), 3);
        scene.members[0].state = Completed;
        scene.generation += 1;
        view.sync_scene(scene, cx);
        assert_eq!(view.selected(), Some(&TeamNodeId::IdleCluster));
        view.revoke_scope(cx);
        assert!(view.selected().is_none());
    });
}

#[gpui::test]
fn team_focus_preserve_active(cx: &mut TestAppContext) {
    use ChildWorkState::*;
    let (_h, canvas, _, vcx) =
        open_canvas_window(cx, 720., 520., false, TeamCanvasLabels::zh_cn());
    let mut scene = build_many_members_scene(0, 1);
    for (i, state) in [
        Running,
        Verifying,
        Stopping,
        Retrying,
        Queued,
        Failed,
        Partial,
        AwaitingApproval,
        NeedsVerification,
        Idle,
        Completed,
    ]
    .into_iter()
    .enumerate()
    {
        let mut node = member(&format!("w{i}"), "same", state);
        node.has_unresolved_blocker = matches!(state, Idle | Completed);
        scene.members.push(node);
    }
    let expected = scene.members.clone();
    scene.members.extend([
        member("x", "same", Idle),
        member("y", "same", Delivered),
        member("z", "same", Stopped),
    ]);
    canvas.update(vcx, |view, cx| {
        view.session_members = true;
        view.sync_scene(scene, cx);
        let nodes = view.current_layout().unwrap().children;
        assert_eq!(nodes.len(), expected.len() + 1);
        assert!(nodes.iter().any(|n| n.id == TeamNodeId::IdleCluster));
        for node in expected {
            assert!(
                nodes
                    .iter()
                    .any(|n| n.id == TeamNodeId::Member(node.key.clone()))
            );
        }
    });
}

include!("canvas_controls_tests.rs");
