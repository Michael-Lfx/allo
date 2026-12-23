#[gpui::test]
fn team_session_fixed_toggle_survives_scroll_zoom_and_repeated_clicks(
    cx: &mut TestAppContext,
) {
    for (width, dark, labels) in [
        (336., true, TeamCanvasLabels::en_us()),
        (500., false, TeamCanvasLabels::zh_cn()),
    ] {
        let (_h, canvas, _, vcx) =
            open_canvas_window_in_mode(cx, width, 480., dark, labels, true);
        let mut scene = build_many_members_scene(24, 1);
        scene.root_label = "Main Agent".into();
        for node in &mut scene.members {
            node.state = ChildWorkState::Idle;
        }
        canvas.update(vcx, |view, cx| {
            view.sync_scene(scene, cx);
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let toggle = vcx
            .debug_bounds("team-canvas-fold-idle")
            .expect("expand control");
        let vp = vcx.debug_bounds("team-canvas-viewport").expect("viewport");
        assert!(toggle.bottom() <= vp.origin.y);
        vcx.simulate_click(toggle.center(), Modifiers::none());
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        canvas.read_with(&*vcx, |view, _| {
            assert!(view.idle_expanded());
            assert!(view.camera().zoom >= 0.99);
            assert!(view.last_cull_stats().rendered_nodes < 25);
        });
        assert!(
            vcx.debug_bounds("team-node-root").expect("root").size.width
                >= px(200.)
        );
        vcx.update(|window, cx| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: vp.center(),
                    delta: ScrollDelta::Lines(point(0., -15.)),
                    ..Default::default()
                }),
                cx,
            );
        });
        canvas.update(vcx, |view, cx| {
            assert!(view.camera().pan_y < -100.);
            assert!(view.camera().zoom >= 0.99);
            view.zoom_by_factor(1.2, cx);
        });
        for expanded in [false, true, false, true] {
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(vcx.debug_bounds("team-canvas-fold-idle"), Some(toggle));
            vcx.simulate_click(toggle.center(), Modifiers::none());
            canvas.read_with(&*vcx, |view, _| {
                assert_eq!(view.idle_expanded(), expanded);
                assert!(view.camera().zoom > 1.1);
            });
        }
    }
}

#[gpui::test]
fn team_session_deep_scroll_clamps_after_reflow_and_scene_shrink(
    cx: &mut TestAppContext,
) {
    let (harness, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        336.,
        480.,
        false,
        TeamCanvasLabels::zh_cn(),
        true,
    );
    let mut scene = build_many_members_scene(24, 1);
    for node in &mut scene.members {
        node.state = ChildWorkState::Running;
    }
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene.clone(), cx);
    });
    assert!(settle_frames(vcx, 8));
    let vp = vcx.debug_bounds("team-canvas-viewport").expect("viewport");
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: vp.center(),
                delta: ScrollDelta::Lines(point(0., -100.)),
                ..Default::default()
            }),
            cx,
        );
    });
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.current_layout().expect("mounted team layout").cols, 1);
        assert!(view.camera().pan_y < -2000.);
    });
    harness.update(vcx, |h, cx| {
        h.width = 500.;
        cx.notify();
    });
    assert!(settle_frames(vcx, 8));
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.current_layout().expect("mounted team layout").cols, 2);
        assert!(view.camera().user_adjusted && view.camera().pan_y < 0.);
        assert!(view.last_cull_stats().rendered_nodes > 0);
    });
    scene.members.truncate(2);
    scene.generation += 1;
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene, cx);
        assert!(view.camera().pan_y.abs() < 1.);
    });
}

#[gpui::test]
fn team_session_narrow_mixed_controls_and_locate_keep_cards_readable(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        280.,
        480.,
        true,
        TeamCanvasLabels::en_us(),
        true,
    );
    let scene = build_many_members_scene(30, 1);
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene, cx);
        view.toggle_idle_group(cx);
    });
    assert!(settle_frames(vcx, 8));
    let toggle = vcx.debug_bounds("team-canvas-fold-idle").expect("toggle");
    let camera = vcx
        .debug_bounds("team-canvas-camera-controls")
        .expect("camera");
    let vp = vcx.debug_bounds("team-canvas-viewport").expect("viewport");
    assert!(toggle.bottom() <= camera.origin.y);
    assert!(camera.right() <= vp.right());
    assert!(camera.size.width >= px(124.));
    canvas.update(vcx, |view, cx| {
        assert!(view.last_cull_stats().offscreen_active_count > 0);
        let before = view.camera();
        view.locate_offscreen_activity(cx);
        assert_eq!(view.camera().zoom, before.zoom);
        assert!(view.camera().pan_y < before.pan_y);
        view.zoom_by_factor(0.1, cx);
        assert!(view.camera().zoom >= 0.85);
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.simulate_click(
        point(camera.right() - px(14.), camera.center().y),
        Modifiers::none(),
    );
    canvas.read_with(&*vcx, |view, _| {
        assert_eq!(view.camera(), TeamCanvasCamera::default());
    });
}

#[gpui::test]
fn team_session_running_member_precedes_queued_backlog(
    cx: &mut TestAppContext,
) {
    let (_h, canvas, _, vcx) = open_canvas_window_in_mode(
        cx,
        500.,
        480.,
        false,
        TeamCanvasLabels::zh_cn(),
        true,
    );
    let mut scene = build_many_members_scene(17, 1);
    for member in &mut scene.members {
        member.state = ChildWorkState::Queued;
        member.has_unresolved_blocker = false;
    }
    scene.members[16].state = ChildWorkState::Running;
    let first = TeamNodeId::Member(scene.members[16].key.clone());
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene, cx);
        assert_eq!(
            view.current_layout().expect("mounted team layout").children[0].id,
            first
        );
    });
}

#[gpui::test]
fn team_session_growing_viewport_reclaims_empty_space_after_scroll(
    cx: &mut TestAppContext,
) {
    let (harness, canvas, _, vcx) = open_canvas_window_in_mode(
        cx, 500., 240., false, TeamCanvasLabels::zh_cn(), true,
    );
    let mut scene = build_many_members_scene(4, 1);
    for node in &mut scene.members {
        node.state = ChildWorkState::Running;
    }
    canvas.update(vcx, |view, cx| {
        view.sync_scene(scene, cx);
    });
    assert!(settle_frames(vcx, 8));
    let vp = vcx.debug_bounds("team-canvas-viewport").expect("viewport");
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: vp.center(),
                delta: ScrollDelta::Lines(point(0., -100.)),
                ..Default::default()
            }),
            cx,
        );
    });
    let before = canvas.read_with(&*vcx, |view, _| view.camera());
    assert!(before.pan_y < 0.);
    harness.update(vcx, |h, cx| {
        h.height = 620.;
        cx.notify();
    });
    assert!(settle_frames(vcx, 8));
    canvas.read_with(&*vcx, |view, _| {
        assert!(view.camera().user_adjusted);
        assert_eq!(view.camera().zoom, before.zoom);
        assert!(view.camera().pan_y.abs() < 1., "{:?}", view.camera());
    });
}
