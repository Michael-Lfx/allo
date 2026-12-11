use super::*;

#[test]
fn durations_follow_the_carbon_ladder() {
    assert_eq!(FAST_FADE.as_millis(), 90);
    assert_eq!(FAST.as_millis(), 150);
    assert_eq!(MODERATE.as_millis(), 240);
    assert_eq!(SLOW.as_millis(), 320);
    assert_eq!(SPIN_ICON.as_millis(), 900);
    assert_eq!(SEARCH_DEBOUNCE.as_millis(), 300);
    assert_eq!(COPY_FEEDBACK.as_millis(), 1200);
    assert_eq!(DRAWER_COPY_FEEDBACK.as_millis(), 1500);
    assert_eq!(ARCHIVE_UNDO_TIMEOUT.as_secs(), 5);
    assert_eq!(TOKEN_SETTLE.as_millis(), 190);
    assert_eq!(SPARKLE_NOD.as_millis(), 320);
    assert_eq!(STOP_AFTER_SEND_GUARD.as_millis(), 400);
    assert!(
        (clamp_composer_height(10.0) - COMPOSER_MIN_HEIGHT).abs()
            < f32::EPSILON
    );
    assert!(
        (clamp_composer_height(400.0) - COMPOSER_MAX_HEIGHT).abs()
            < f32::EPSILON
    );
    assert!(
        (clamp_composer_height(f32::NAN) - COMPOSER_MIN_HEIGHT).abs()
            < f32::EPSILON
    );
    assert!(SLOW.as_millis() < 800);
    assert!(FLIP.as_millis() < 400);
    assert!(AUTO_HEIGHT.as_millis() < 400);
}

fn assert_endpoints(curve: impl Fn(f32) -> f32) {
    assert!(curve(0.0).abs() < 0.01, "start must be 0");
    assert!((curve(1.0) - 1.0).abs() < 0.01, "end must be 1");
}

#[test]
fn every_curve_starts_at_zero_and_ends_at_one() {
    assert_endpoints(standard());
    assert_endpoints(entrance());
    assert_endpoints(exit());
    assert_endpoints(out_quint());
    assert_endpoints(flip_glide());
}

fn assert_monotonic(curve: impl Fn(f32) -> f32) {
    let mut previous = curve(0.0);
    for step in 1..=20 {
        let value = curve(step as f32 / 20.0);
        assert!(
            value + 0.001 >= previous,
            "curve must not go backwards at {step}"
        );
        previous = value;
    }
}

#[test]
fn curves_are_monotonic() {
    assert_monotonic(cubic_bezier(0.2, 0.0, 0.38, 0.9));
    assert_monotonic(out_quint());
    assert_monotonic(flip_glide());
}

#[test]
fn pulsing_sine_peaks_midway_and_returns_to_zero() {
    let wave = pulsing_sine();
    assert!(wave(0.0).abs() < 0.001);
    assert!((wave(0.5) - 1.0).abs() < 0.001);
    assert!(wave(1.0).abs() < 0.001);
}

#[test]
fn travel_scale_clamps_under_reduced_motion() {
    assert!((travel_scale(MotionPolicy::Reduced) - 0.0).abs() < f32::EPSILON);
    assert!((travel_scale(MotionPolicy::Full) - 1.0).abs() < f32::EPSILON);
}

#[test]
fn flip_deltas_capture_reordered_rows_and_ignore_unchanged() {
    let prev = vec!["a".into(), "b".into(), "c".into()];
    let next = vec!["c".into(), "a".into(), "b".into()];
    let deltas = compute_flip_deltas(&prev, &next, 36.0);
    assert!((deltas["c"] - 72.0).abs() < 0.01);
    assert!((deltas["a"] + 36.0).abs() < 0.01);
    assert!((deltas["b"] + 36.0).abs() < 0.01);

    let mut state = FlipState::default();
    state.reconcile(&prev, 36.0);
    assert_eq!(state.offset_for("a"), None);
    state.reconcile(&next, 36.0);
    let (epoch, delta) = state.offset_for("c").expect("c moved");
    assert_eq!(epoch, 1);
    assert!((delta - 72.0).abs() < 0.01);
    // Reconciling the same order again does not bump epoch.
    state.reconcile(&next, 36.0);
    assert_eq!(state.offset_for("c").map(|(e, _)| e), Some(1));
}

struct RevealHarness {
    measured: Entity<f32>,
}

impl gpui::Render for RevealHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let current = *self.measured.read(cx);
        div().w(px(320.)).h(px(320.)).child(auto_height_reveal(
            "reveal-test",
            current,
            MotionPolicy::Full,
            measure_height(div().w_full().h(px(120.)), self.measured.clone()),
        ))
    }
}

#[gpui::test]
fn auto_height_reveal_does_not_squash_measured_content(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    let measured = cx.update(|cx| cx.new(|_| 120.0_f32));
    let harness = measured.clone();
    let (_view, cx) =
        cx.add_window_view(|_, _| RevealHarness { measured: harness });
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let stored = cx.update(|_, cx| *measured.read(cx));
    assert!(
        stored >= 119.5,
        "intermediate height clip must not squash measured height: {stored}"
    );
}

struct SpringHarness {
    phases: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
}

impl gpui::Render for SpringHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let phases = self.phases.clone();
        div().w(px(160.)).h(px(160.)).child(
            div().w(px(80.)).h(px(40.)).with_spring(
                "spring-test",
                gpui::SpringAnimation::new(spring_snappy())
                    .to(1.0_f32)
                    .from(0.0_f32),
                move |el, phase| {
                    phases.borrow_mut().push(phase);
                    el.opacity(phase.clamp(0.0, 1.0))
                        .relative()
                        .top(px(12.0 * (1.0 - phase)))
                },
            ),
        )
    }
}

#[gpui::test]
fn spring_entrance_advances_across_frames_and_settles(
    cx: &mut gpui::TestAppContext,
) {
    let phases = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (_view, cx) = cx.add_window_view({
        let phases = phases.clone();
        move |_, _| SpringHarness { phases }
    });
    cx.run_until_parked();
    assert_eq!(
        phases.borrow().first().copied(),
        Some(0.0),
        "spring must start at its initial pose"
    );

    cx.executor().advance_clock(Duration::from_millis(32));
    let scheduled = cx.update(gpui::Window::simulate_next_frame);
    cx.run_until_parked();
    assert!(
        scheduled > 0,
        "active spring must schedule animation frames"
    );
    let mid = *phases.borrow().last().expect("spring recorded mid frame");
    assert!(
        mid > 0.0 && mid < 1.0,
        "spring must progress through intermediate frame: {mid}"
    );

    let mut settled = false;
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(32));
        let callbacks = cx.update(gpui::Window::simulate_next_frame);
        cx.run_until_parked();
        if callbacks == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled, "spring must settle with zero remaining callbacks");
    let final_phase = *phases.borrow().last().expect("spring recorded end");
    assert!(
        (final_phase - 1.0).abs() <= 0.005,
        "spring must settle near target 1.0, got {final_phase}"
    );
}

#[gpui::test]
fn reduced_motion_snaps_spring_to_target_without_travel(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let phases = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (_view, cx) = cx.add_window_view({
        let phases = phases.clone();
        move |_, _| SpringHarness { phases }
    });
    cx.run_until_parked();
    assert_eq!(*phases.borrow(), vec![1.0]);
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
}

struct SpinningIconHarness {
    renders: std::rc::Rc<std::cell::Cell<usize>>,
}

impl gpui::Render for SpinningIconHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        self.renders.set(self.renders.get() + 1);
        div()
            .w(px(64.))
            .h(px(64.))
            .child(crate::icons::loader_circle().spinning(MotionPolicy::Full))
    }
}

#[gpui::test]
fn spinning_icon_advances_without_rerendering_view(
    cx: &mut gpui::TestAppContext,
) {
    let renders = std::rc::Rc::new(std::cell::Cell::new(0));
    let (_view, cx) = cx.add_window_view({
        let renders = renders.clone();
        move |_, _| SpinningIconHarness { renders }
    });
    cx.run_until_parked();
    let initial_renders = renders.get();
    assert!(initial_renders >= 1);

    for _ in 0..3 {
        cx.executor().advance_clock(Duration::from_millis(120));
        cx.update(gpui::Window::simulate_next_frame);
        cx.run_until_parked();
    }
    assert_eq!(
        renders.get(),
        initial_renders,
        "GPU-clock SVG rotation must not trigger view re-renders"
    );
}

struct CritSpringHarness {
    phases: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
}

impl gpui::Render for CritSpringHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        let phases = self.phases.clone();
        div().w(px(160.)).h(px(160.)).child(
            div().w(px(80.)).h(px(40.)).with_spring(
                "spring-crit-test",
                gpui::SpringAnimation::new(spring_crit())
                    .to(1.0_f32)
                    .from(0.0_f32),
                move |el, phase| {
                    phases.borrow_mut().push(phase);
                    el.opacity(phase.clamp(0.0, 1.0))
                },
            ),
        )
    }
}

#[gpui::test]
fn spring_crit_is_strictly_monotonic_with_zero_overshoot_and_settles(
    cx: &mut gpui::TestAppContext,
) {
    let phases = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (_view, cx) = cx.add_window_view({
        let phases = phases.clone();
        move |_, _| CritSpringHarness { phases }
    });
    cx.run_until_parked();
    assert_eq!(phases.borrow().first().copied(), Some(0.0));

    let mut settled = false;
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(16));
        let callbacks = cx.update(gpui::Window::simulate_next_frame);
        cx.run_until_parked();
        if callbacks == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled, "spring_crit must settle with zero callbacks");

    let recorded = phases.borrow();
    assert!(
        recorded.len() >= 3,
        "spring_crit must animate over multiple frames"
    );
    let mut prev = 0.0_f32;
    for &phase in recorded.iter() {
        assert!(
            (0.0..=1.0).contains(&phase),
            "spring_crit must never overshoot [0, 1]: {phase}"
        );
        assert!(
            phase + 1e-6 >= prev,
            "spring_crit must be monotonically non-decreasing: prev={prev}, cur={phase}"
        );
        prev = phase;
    }
    assert!(
        recorded.iter().any(|&p| p > 0.0 && p < 1.0),
        "spring_crit must pass through intermediate frames"
    );
    assert!((*recorded.last().expect("recorded final") - 1.0).abs() <= 0.005);
}

#[gpui::test]
fn spring_crit_snaps_in_one_frame_under_reduce_motion(
    cx: &mut gpui::TestAppContext,
) {
    cx.update(|cx| cx.set_reduce_motion(true));
    let phases = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (_view, cx) = cx.add_window_view({
        let phases = phases.clone();
        move |_, _| CritSpringHarness { phases }
    });
    cx.run_until_parked();
    assert_eq!(*phases.borrow(), vec![1.0]);
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
}

struct ChevronHarness {
    expanded: bool,
    policy: MotionPolicy,
}

impl gpui::Render for ChevronHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        div().w(px(64.)).h(px(64.)).child(rotating_chevron(
            "chevron-test",
            self.expanded,
            px(14.),
            self.policy,
        ))
    }
}

#[gpui::test]
fn rotating_chevron_reverses_mid_flight_smoothly_and_settles(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|_, _| ChevronHarness {
        expanded: false,
        policy: MotionPolicy::Full,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(
        cx.update(gpui::Window::simulate_next_frame),
        0,
        "initial settled chevron must schedule 0 callbacks"
    );

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(Duration::from_millis(32));
    let forward_cb = cx.update(gpui::Window::simulate_next_frame);
    assert!(forward_cb > 0, "opening chevron must animate");
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // Reverse mid-flight back to 0 before settling.
    view.update(cx, |v, cx| {
        v.expanded = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(Duration::from_millis(16));
    let reverse_cb = cx.update(gpui::Window::simulate_next_frame);
    assert!(
        reverse_cb > 0,
        "mid-flight reversal must continue animating without snapping"
    );

    let mut settled = false;
    for _ in 0..80 {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor().advance_clock(Duration::from_millis(24));
        if cx.update(gpui::Window::simulate_next_frame) == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled, "reversed chevron must settle to 0 callbacks");
}

#[gpui::test]
fn rotating_icon_reverses_angle_trajectory_without_snapping(
    cx: &mut gpui::TestAppContext,
) {
    struct AngleHarness {
        target: f32,
        angles: std::rc::Rc<std::cell::RefCell<Vec<f32>>>,
    }
    impl gpui::Render for AngleHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let angles = self.angles.clone();
            div().size(px(32.)).with_spring(
                "rot-angle-test",
                SpringAnimation::new(spring_snappy()).to(self.target),
                move |el, angle| {
                    angles.borrow_mut().push(angle);
                    el
                },
            )
        }
    }

    let angles = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let (view, cx) = cx.add_window_view({
        let angles = angles.clone();
        move |_, _| AngleHarness {
            target: 0.0,
            angles,
        }
    });
    cx.run_until_parked();
    assert_eq!(*angles.borrow(), vec![0.0]);

    view.update(cx, |v, cx| {
        v.target = FRAC_PI_2;
        cx.notify();
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(32));
    assert!(cx.update(gpui::Window::simulate_next_frame) > 0);
    cx.run_until_parked();
    let mid = *angles.borrow().last().expect("mid angle");
    assert!(mid > 0.0 && mid < FRAC_PI_2, "unexpected mid angle {mid}");

    view.update(cx, |v, cx| {
        v.target = 0.0;
        cx.notify();
    });
    cx.run_until_parked();
    let right_after_flip = *angles.borrow().last().expect("flip angle");
    assert!(
        right_after_flip >= mid - 0.01,
        "reversal must not snap immediately to 0: mid={mid}, after={right_after_flip}"
    );

    let mut settled = false;
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(24));
        let cb = cx.update(gpui::Window::simulate_next_frame);
        cx.run_until_parked();
        if cb == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled);
    let end = *angles.borrow().last().expect("end angle");
    assert!(end.abs() <= 0.005, "angle must settle near 0, got {end}");
}

#[gpui::test]
fn rotating_icon_and_chevron_snap_under_reduced_motion(
    cx: &mut gpui::TestAppContext,
) {
    let (view, cx) = cx.add_window_view(|_, _| ChevronHarness {
        expanded: true,
        policy: MotionPolicy::Reduced,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);

    view.update(cx, |v, cx| {
        v.expanded = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);

    // Also verify global reduce_motion snaps MotionPolicy::Full with 0 callbacks.
    cx.update(|_, cx| cx.set_reduce_motion(true));
    view.update(cx, |v, cx| {
        v.policy = MotionPolicy::Full;
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
}

struct CollapsibleHarness {
    expanded: bool,
    measured: Entity<f32>,
    estimated_height: f32,
    policy: MotionPolicy,
    child_height: f32,
    interactive_child: bool,
}

impl gpui::Render for CollapsibleHarness {
    fn render(
        &mut self,
        _window: &mut gpui::Window,
        _cx: &mut gpui::Context<'_, Self>,
    ) -> impl IntoElement {
        use gpui::{InteractiveElement as _, StatefulInteractiveElement as _};
        let theme = crate::ResolvedTheme::default();
        let mut inner = div().w_full();
        if self.child_height > 0.0 {
            inner = inner.h(px(self.child_height));
        }
        if self.interactive_child {
            inner = inner.child(
                crate::interactive(
                    "collapsible-secret-btn",
                    "Hidden Action",
                    &theme,
                )
                .h(px(32.))
                .on_click(|_, _, _| {}),
            );
        }
        div().w(px(320.)).h(px(400.)).child(
            div()
                .w_full()
                .debug_selector(|| "collapsible-shell".to_owned())
                .child(collapsible_reveal(
                    "collapsible-test",
                    self.expanded,
                    self.measured.clone(),
                    self.estimated_height,
                    self.policy,
                    inner,
                )),
        )
    }
}

fn shell_height(cx: &mut gpui::VisualTestContext) -> f32 {
    cx.debug_bounds("collapsible-shell")
        .map_or(0.0, |b| f32::from(b.size.height))
}

#[gpui::test]
fn collapsible_reveal_first_open_from_zero_measured_glides_through_estimated_height(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    let measured = cx.update(|cx| cx.new(|_| 0.0_f32));
    let (view, cx) = cx.add_window_view({
        move |_, _| CollapsibleHarness {
            expanded: false,
            measured,
            estimated_height: 120.0,
            policy: MotionPolicy::Full,
            child_height: 120.0,
            interactive_child: false,
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(shell_height(cx) <= 0.5);

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(Duration::from_millis(32));
    assert!(cx.update(gpui::Window::simulate_next_frame) > 0);
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let mid_h = shell_height(cx);
    assert!(
        mid_h > 0.5 && mid_h < 119.5,
        "first expand from measured=0 must produce intermediate height in (0, 120), got {mid_h}"
    );

    let mut settled = false;
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(24));
        let cb = cx.update(gpui::Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cb == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled);
    let final_h = shell_height(cx);
    assert!(
        (final_h - 120.0).abs() <= 1.0,
        "settled expanded height must reach 120px, got {final_h}"
    );
}

#[gpui::test]
fn collapsible_reveal_uses_estimated_height_even_when_child_has_zero_natural_height(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    let measured = cx.update(|cx| cx.new(|_| 0.0_f32));
    let (view, cx) = cx.add_window_view({
        move |_, _| CollapsibleHarness {
            expanded: false,
            measured,
            estimated_height: 120.0,
            policy: MotionPolicy::Full,
            child_height: 0.0,
            interactive_child: false,
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(Duration::from_millis(32));
    assert!(cx.update(gpui::Window::simulate_next_frame) > 0);
    cx.update(|window, cx| window.draw(cx).clear(cx));

    let mid_h = shell_height(cx);
    assert!(
        mid_h > 0.5 && mid_h < 119.5,
        "estimated_height=120 must drive intermediate height in (0, 120), got {mid_h}"
    );
}

#[gpui::test]
fn collapsible_reveal_mid_flight_reversal_reverses_smoothly_and_settles(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    let measured = cx.update(|cx| cx.new(|_| 0.0_f32));
    let (view, cx) = cx.add_window_view({
        move |_, _| CollapsibleHarness {
            expanded: false,
            measured,
            estimated_height: 120.0,
            policy: MotionPolicy::Full,
            child_height: 120.0,
            interactive_child: false,
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for _ in 0..2 {
        cx.executor().advance_clock(Duration::from_millis(24));
        assert!(cx.update(gpui::Window::simulate_next_frame) > 0);
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let mid_h = shell_height(cx);
    assert!(mid_h > 5.0 && mid_h < 115.0, "expected mid_h, got {mid_h}");

    // Interrupt mid-flight and reverse to collapsed.
    view.update(cx, |v, cx| {
        v.expanded = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.executor().advance_clock(Duration::from_millis(16));
    assert!(
        cx.update(gpui::Window::simulate_next_frame) > 0,
        "collapsing reversal must schedule animation frames"
    );
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let post_reverse_h = shell_height(cx);
    assert!(
        post_reverse_h > 0.5,
        "reversal must not snap immediately to 0: got {post_reverse_h}"
    );

    let mut settled = false;
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(24));
        let cb = cx.update(gpui::Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cb == 0 {
            settled = true;
            break;
        }
    }
    assert!(settled);
    assert!(
        shell_height(cx) <= 0.5,
        "settled collapsed shell must return to 0px"
    );
}

#[gpui::test]
fn collapsible_reveal_collapsed_state_renders_zero_interactive_children(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    use gpui_kit::test::TestQueryExt as _;
    let measured = cx.update(|cx| cx.new(|_| 0.0_f32));
    let (view, cx) = cx.add_window_view({
        move |_, _| CollapsibleHarness {
            expanded: false,
            measured,
            estimated_height: 80.0,
            policy: MotionPolicy::Full,
            child_height: 60.0,
            interactive_child: true,
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, _| {
        assert!(
            window.find_all_by_label("Hidden Action").is_empty(),
            "initial collapsed state must mount 0 interactive child nodes"
        );
    });

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(24));
        let cb = cx.update(gpui::Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cb == 0 {
            break;
        }
    }
    cx.update(|window, _| {
        let visible = window
            .find_all_by_label("Hidden Action")
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(visible, 1, "expanded state must render interactive child");
    });

    view.update(cx, |v, cx| {
        v.expanded = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    for _ in 0..80 {
        cx.executor().advance_clock(Duration::from_millis(24));
        let cb = cx.update(gpui::Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        if cb == 0 {
            break;
        }
    }
    // One extra draw ensures unmounted element registrations are pruned.
    cx.update(|window, cx| window.draw(cx).clear(cx));
    cx.update(|window, _| {
        let any_visible = window
            .find_all_by_label("Hidden Action")
            .into_iter()
            .any(|el| el.visible());
        assert!(
            !any_visible,
            "collapsed settled state must render 0 visible interactive nodes"
        );
        assert!(
            window.find_all_by_label("Hidden Action").is_empty(),
            "collapsed settled state must drop interactive child nodes"
        );
    });
}

#[gpui::test]
fn collapsible_reveal_reduced_motion_snaps_immediately_with_zero_callbacks(
    cx: &mut gpui::TestAppContext,
) {
    use gpui::AppContext as _;
    use gpui_kit::test::TestQueryExt as _;
    let measured = cx.update(|cx| cx.new(|_| 0.0_f32));
    let (view, cx) = cx.add_window_view({
        move |_, _| CollapsibleHarness {
            expanded: false,
            measured,
            estimated_height: 120.0,
            policy: MotionPolicy::Reduced,
            child_height: 120.0,
            interactive_child: true,
        }
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
    assert!(shell_height(cx) <= 0.5);
    cx.update(|window, _| {
        assert!(window.find_all_by_label("Hidden Action").is_empty());
    });

    view.update(cx, |v, cx| {
        v.expanded = true;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
    assert!((shell_height(cx) - 120.0).abs() <= 1.0);
    cx.update(|window, _| {
        let visible = window
            .find_all_by_label("Hidden Action")
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(visible, 1);
    });

    view.update(cx, |v, cx| {
        v.expanded = false;
        cx.notify();
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert_eq!(cx.update(gpui::Window::simulate_next_frame), 0);
    assert!(shell_height(cx) <= 0.5);
}

#[gpui::test]
fn view_transition_and_counter_roll_respect_full_vs_reduced_motion(
    cx: &mut gpui::TestAppContext,
) {
    struct RevealAnimHarness {
        policy: MotionPolicy,
    }
    impl gpui::Render for RevealAnimHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            use gpui::InteractiveElement as _;
            div()
                .w(px(320.))
                .h(px(200.))
                .child(view_transition_reveal(
                    "view-trans-test",
                    1.0,
                    self.policy,
                    div()
                        .w(px(120.))
                        .h(px(40.))
                        .debug_selector(|| "view-trans-inner".to_owned()),
                ))
                .child(counter_roll_reveal(
                    "counter-roll-test",
                    self.policy,
                    div()
                        .w(px(48.))
                        .h(px(20.))
                        .debug_selector(|| "counter-roll-inner".to_owned()),
                ))
        }
    }

    // Full motion: spatial travel occurs from initial offset back to 0.
    let (_full_view, full_cx) = cx.add_window_view(|_, _| RevealAnimHarness {
        policy: MotionPolicy::Full,
    });
    full_cx.update(|window, cx| window.draw(cx).clear(cx));
    let start_x = f32::from(
        full_cx
            .debug_bounds("view-trans-inner")
            .expect("view-trans start")
            .origin
            .x,
    );
    let start_y = f32::from(
        full_cx
            .debug_bounds("counter-roll-inner")
            .expect("counter start")
            .origin
            .y,
    );
    assert!((start_x - ENTER_OFFSET).abs() < 0.5);

    full_cx.executor().advance_clock(Duration::from_millis(320));
    let _ = full_cx.update(gpui::Window::simulate_next_frame);
    full_cx.update(|window, cx| window.draw(cx).clear(cx));
    let end_x = f32::from(
        full_cx
            .debug_bounds("view-trans-inner")
            .expect("view-trans end")
            .origin
            .x,
    );
    let end_y = f32::from(
        full_cx
            .debug_bounds("counter-roll-inner")
            .expect("counter end")
            .origin
            .y,
    );
    assert!(end_x.abs() < 0.5, "settled x must reach 0, got {end_x}");
    assert!(
        (start_y - end_y - 4.0).abs() < 0.5,
        "counter roll must travel 4px vertically: start={start_y}, end={end_y}"
    );

    // Reduced policy: zero spatial displacement across frames (pure opacity fade).
    let (_red_view, red_cx) = cx.add_window_view(|_, _| RevealAnimHarness {
        policy: MotionPolicy::Reduced,
    });
    red_cx.update(|window, cx| window.draw(cx).clear(cx));
    let red_start_x = f32::from(
        red_cx
            .debug_bounds("view-trans-inner")
            .expect("reduced view-trans")
            .origin
            .x,
    );
    let red_start_y = f32::from(
        red_cx
            .debug_bounds("counter-roll-inner")
            .expect("reduced counter")
            .origin
            .y,
    );
    assert!(
        red_start_x.abs() < 0.5,
        "reduced view_transition_reveal must have 0 horizontal travel: {red_start_x}"
    );

    red_cx.executor().advance_clock(Duration::from_millis(320));
    let _ = red_cx.update(gpui::Window::simulate_next_frame);
    red_cx.update(|window, cx| window.draw(cx).clear(cx));
    let red_end_y = f32::from(
        red_cx
            .debug_bounds("counter-roll-inner")
            .expect("reduced counter end")
            .origin
            .y,
    );
    assert!(
        (red_start_y - red_end_y).abs() < 0.01,
        "reduced counter_roll_reveal must have 0 vertical travel"
    );
}

#[gpui::test]
fn token_revive_preserves_exact_pill_size_across_full_and_reduced(
    cx: &mut gpui::TestAppContext,
) {
    struct TokenReviveLayoutHarness {
        full_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
        reduced_bounds:
            std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
    }

    impl gpui::Render for TokenReviveLayoutHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let theme = crate::ResolvedTheme::default();
            div()
                .w(px(260.))
                .h(px(64.))
                .flex()
                .items_start()
                .gap(px(8.))
                .child(
                    div()
                        .on_children_prepainted({
                            let out = self.full_bounds.clone();
                            move |bounds, _, _| {
                                out.set(bounds.first().copied());
                            }
                        })
                        .child(token_revive(
                            "revive-full",
                            theme.focus_ring(),
                            px(6.),
                            MotionPolicy::Full,
                            div().w(px(72.)).h(px(20.)),
                        )),
                )
                .child(
                    div()
                        .on_children_prepainted({
                            let out = self.reduced_bounds.clone();
                            move |bounds, _, _| {
                                out.set(bounds.first().copied());
                            }
                        })
                        .child(token_revive(
                            "revive-reduced",
                            theme.focus_ring(),
                            px(6.),
                            MotionPolicy::Reduced,
                            div().w(px(72.)).h(px(20.)),
                        )),
                )
        }
    }

    let full_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
    let reduced_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
    let (_view, cx) = cx.add_window_view({
        let full_bounds = full_bounds.clone();
        let reduced_bounds = reduced_bounds.clone();
        move |_, _| TokenReviveLayoutHarness {
            full_bounds,
            reduced_bounds,
        }
    });
    cx.run_until_parked();

    let full = full_bounds.get().expect("full token_revive measured");
    let reduced = reduced_bounds.get().expect("reduced token_revive measured");
    assert_eq!(full.size, gpui::size(px(72.), px(20.)));
    assert_eq!(reduced.size, gpui::size(px(72.), px(20.)));
    assert_eq!(full.size, reduced.size);
}

#[gpui::test]
fn live_dot_schedules_zero_animation_frames_and_preserves_6px_layout(
    cx: &mut gpui::TestAppContext,
) {
    struct LiveDotHarness {
        full_bounds: std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
        reduced_bounds:
            std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
    }
    impl gpui::Render for LiveDotHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let color = crate::ResolvedTheme::default().status_active();
            div()
                .w(px(64.))
                .h(px(32.))
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .on_children_prepainted({
                            let out = self.full_bounds.clone();
                            move |bounds, _, _| {
                                out.set(bounds.first().copied());
                            }
                        })
                        .child(live_dot("dot-full", color, MotionPolicy::Full)),
                )
                .child(
                    div()
                        .on_children_prepainted({
                            let out = self.reduced_bounds.clone();
                            move |bounds, _, _| {
                                out.set(bounds.first().copied());
                            }
                        })
                        .child(live_dot(
                            "dot-reduced",
                            color,
                            MotionPolicy::Reduced,
                        )),
                )
        }
    }

    let full_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
    let reduced_bounds = std::rc::Rc::new(std::cell::Cell::new(None));
    let (_view, cx) = cx.add_window_view({
        let full_bounds = full_bounds.clone();
        let reduced_bounds = reduced_bounds.clone();
        move |_, _| LiveDotHarness {
            full_bounds,
            reduced_bounds,
        }
    });
    cx.run_until_parked();
    assert_eq!(
        cx.update(gpui::Window::simulate_next_frame),
        0,
        "live_dot must not schedule infinite CPU animation frames"
    );
    let full = full_bounds.get().expect("full live_dot bounds");
    let reduced = reduced_bounds.get().expect("reduced live_dot bounds");
    assert_eq!(full.size, gpui::size(px(6.), px(6.)));
    assert_eq!(reduced.size, gpui::size(px(6.), px(6.)));
}
