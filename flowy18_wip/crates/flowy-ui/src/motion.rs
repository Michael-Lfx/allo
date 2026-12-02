//! Motion tokens, Linger-inspired curves, arithmetic FLIP helpers, and
//! pre-measured height utilities shared across `flowy-app` and `flowy-studio`.
//!
//! Durations follow IBM Carbon's ladder for routine transitions plus tuned
//! windows for sidebar FLIP gliding, smooth height collapse, and conditional
//! breathing liveness.

use std::collections::HashMap;
use std::f32::consts::TAU;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Element, ElementId, Entity,
    IntoElement, ParentElement, SpringConfig, Styled, div, px,
};

use crate::{MotionPolicy, PrepaintBounds};

/// Subtle fast opacity fade for hover tooltips and information popovers.
pub const FAST_FADE: Duration = Duration::from_millis(90);
/// High-frequency state change, such as selecting a chip.
pub const FAST: Duration = Duration::from_millis(150);
/// Medium change, such as swapping the example cards.
pub const MODERATE: Duration = Duration::from_millis(240);
/// Large travel, such as opening or closing the deliverables drawer.
pub const SLOW: Duration = Duration::from_millis(320);
/// Sidebar row FLIP glide duration when items pin or reorder.
pub const FLIP: Duration = Duration::from_millis(280);
/// Pre-measured collapsible body expansion/collapse duration.
pub const AUTO_HEIGHT: Duration = Duration::from_millis(220);
/// Continuous GPU rotation period for spinning status/loading icons.
pub const SPIN_ICON: Duration = Duration::from_millis(900);
/// Subtle breathing liveness cycle when hovered or actively running.
pub const PULSE: Duration = Duration::from_millis(2400);
/// Progress-ring breathing cycle for active flowchart branches.
pub const RING_PULSE: Duration = Duration::from_millis(1600);
/// Directed flowchart edge pulse cycle for running branches.
pub const FLOW_EDGE: Duration = Duration::from_millis(1200);
/// Rolling pill counter arrival duration.
pub const COUNTER_ROLL: Duration = Duration::from_millis(180);
/// Debounce interval for remote market and library search queries.
pub const SEARCH_DEBOUNCE: Duration = Duration::from_millis(300);
/// Transient checkmark feedback after copying a chat message.
pub const COPY_FEEDBACK: Duration = Duration::from_millis(1200);
/// Transient checkmark feedback after copying preview or step output in the drawer.
pub const DRAWER_COPY_FEEDBACK: Duration = Duration::from_millis(1500);
/// Auto-dismiss window for conversation archive undo notices.
pub const ARCHIVE_UNDO_TIMEOUT: Duration = Duration::from_secs(5);

/// Entrance travel in pixels. Fading alone is invisible on a dark surface;
/// movement is what the eye actually catches.
pub const ENTER_OFFSET: f32 = 8.;

/// Snappy spring physics for compact floating surfaces (popovers, menus, icon flips).
#[must_use]
pub const fn spring_snappy() -> SpringConfig {
    SpringConfig::new(420.0, 34.0, 1.0)
}

/// Composed spring physics for larger panels (modal sheets, side drawers).
#[must_use]
pub const fn spring_sheet() -> SpringConfig {
    SpringConfig::new(320.0, 30.0, 1.0)
}

/// Scales positional travel for accessibility: returns `0.0` under reduced
/// motion so elements keep opacity feedback without spatial displacement.
#[must_use]
pub const fn travel_scale(policy: MotionPolicy) -> f32 {
    match policy {
        MotionPolicy::Reduced => 0.0,
        MotionPolicy::Full => 1.0,
    }
}

/// Carbon standard easing, `cubic-bezier(0.2, 0, 0.38, 0.9)`.
pub fn standard() -> impl Fn(f32) -> f32 + 'static {
    cubic_bezier(0.2, 0.0, 0.38, 0.9)
}

/// Carbon entrance easing, `cubic-bezier(0, 0, 0.38, 0.9)`.
pub fn entrance() -> impl Fn(f32) -> f32 + 'static {
    cubic_bezier(0.0, 0.0, 0.38, 0.9)
}

/// Carbon exit easing, `cubic-bezier(0.2, 0, 1, 0.9)`.
pub fn exit() -> impl Fn(f32) -> f32 + 'static {
    cubic_bezier(0.2, 0.0, 1.0, 0.9)
}

/// Quintic ease-out (`1 - (1 - t)^5`): crisp launch with a feather-soft settle,
/// used for smooth collapsible height and drawer entrances.
pub fn out_quint() -> impl Fn(f32) -> f32 + 'static {
    move |t| {
        let u = 1.0 - t.clamp(0.0, 1.0);
        let u2 = u * u;
        (u2 * u2).mul_add(-u, 1.0)
    }
}

/// Linger-style sidebar FLIP glide curve, `cubic-bezier(0.22, 1.0, 0.36, 1.0)`.
pub fn flip_glide() -> impl Fn(f32) -> f32 + 'static {
    cubic_bezier(0.22, 1.0, 0.36, 1.0)
}

/// Smooth breathing wave `0 -> 1 -> 0` for conditional working/hover liveness.
pub fn pulsing_sine() -> impl Fn(f32) -> f32 + 'static {
    move |t| {
        let t = t.clamp(0.0, 1.0);
        0.5f32.mul_add(-(t * TAU).cos(), 0.5)
    }
}

/// Samples a CSS-style cubic-bezier curve: solves x for the requested `t`,
/// then evaluates y at that parameter.
pub fn cubic_bezier(
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
) -> impl Fn(f32) -> f32 + 'static {
    move |t| {
        let t = t.clamp(0.0, 1.0);
        let mut low = 0.0;
        let mut high = 1.0;
        // 12 bisection steps resolve the parameter to about 1/4096.
        for _ in 0..12 {
            let mid = f32::midpoint(low, high);
            if axis(mid, x1, x2) < t {
                low = mid;
            } else {
                high = mid;
            }
        }
        axis(f32::midpoint(low, high), y1, y2)
    }
}

/// One axis of a cubic bezier whose endpoints are fixed at 0 and 1.
fn axis(t: f32, p1: f32, p2: f32) -> f32 {
    let u = 1.0 - t;
    (t * t).mul_add(t, (3.0 * u * t * t).mul_add(p2, 3.0 * u * u * t * p1))
}

/// Holds the curve at 0 for the first `share` of the run, then plays it. This
/// is how siblings stagger: GPUI's [`gpui::Animation`] has no delay field.
pub fn delayed(
    share: f32,
    ease: impl Fn(f32) -> f32 + 'static,
) -> impl Fn(f32) -> f32 + 'static {
    let share = share.clamp(0.0, 0.9);
    move |t| {
        if t <= share {
            0.0
        } else {
            ease((t - share) / (1.0 - share))
        }
    }
}

/// Delay share for the `index`-th sibling, expressed in milliseconds against
/// the run's total so callers do not hand-tune fractions.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn stagger(index: u64, step_ms: u64, total: Duration) -> f32 {
    let delay = index as f32 * step_ms as f32;
    (delay / total.as_millis().max(1) as f32).min(0.75)
}

/// Pure arithmetic FLIP delta calculator for uniform-pitch lists.
///
/// When an item moves from index `old_idx` to `new_idx`, it starts offset by
/// `(old_idx - new_idx) * row_pitch` pixels and glides back to `0`.
#[must_use]
#[allow(clippy::cast_precision_loss)]
pub fn compute_flip_deltas(
    prev_order: &[String],
    next_order: &[String],
    row_pitch: f32,
) -> HashMap<String, f32> {
    if prev_order.is_empty() || row_pitch <= 0.0 {
        return HashMap::new();
    }
    let prev_index: HashMap<&str, usize> = prev_order
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut deltas = HashMap::new();
    for (new_idx, id) in next_order.iter().enumerate() {
        if let Some(&old_idx) = prev_index.get(id.as_str())
            && old_idx != new_idx
        {
            let delta = (old_idx as f32 - new_idx as f32) * row_pitch;
            deltas.insert(id.clone(), delta);
        }
    }
    deltas
}

/// Stateful FLIP tracker suitable for `window.use_keyed_state(...)` in GPUI.
#[derive(Clone, Debug, Default)]
pub struct FlipState {
    last_order: Vec<String>,
    deltas: HashMap<String, f32>,
    epoch: u64,
}

impl FlipState {
    /// Updates the tracked order. When any surviving item shifts index, a new
    /// animation epoch starts with each moved item's vertical starting offset.
    pub fn reconcile(&mut self, next_order: &[String], row_pitch: f32) {
        if self.last_order == next_order {
            return;
        }
        let deltas =
            compute_flip_deltas(&self.last_order, next_order, row_pitch);
        self.last_order.clear();
        self.last_order.extend(next_order.iter().cloned());
        if deltas.is_empty() {
            self.deltas.clear();
        } else {
            self.epoch = self.epoch.wrapping_add(1);
            self.deltas = deltas;
        }
    }

    /// Returns `(epoch, starting_offset_px)` if `id` moved in the latest reorder.
    #[must_use]
    pub fn offset_for(&self, id: &str) -> Option<(u64, f32)> {
        self.deltas
            .get(id)
            .copied()
            .map(|delta| (self.epoch, delta))
    }
}

/// Records an element's natural laid-out height into `measured` after prepaint
/// without triggering reactive redraw loops.
pub fn measure_height<E: Element>(
    element: E,
    measured: Entity<f32>,
) -> PrepaintBounds<E> {
    let weak = measured.downgrade();
    PrepaintBounds::new(element, move |bounds, cx: &mut App| {
        let height = f32::from(bounds.size.height);
        if height <= 0.5 {
            return;
        }
        let _ = weak.update(cx, |stored, _| {
            if (*stored - height).abs() > 0.5 {
                *stored = height;
            }
        });
    })
}

/// Pre-measured smooth height reveal container (GPUI equivalent of Linger's
/// `AutoHeight`).
///
/// When `measured_height > 1.0` and `policy == MotionPolicy::Full`, animates
/// container height from `0` to `measured_height` with `.overflow_hidden()`
/// using `out_quint()`, releasing the height constraint once `delta >= 0.995`
/// so dynamically growing content is never clipped. Inner content is marked
/// `flex_shrink_0` inside a flex column so Flexbox never squashes a nested
/// `measure_height` element during intermediate animation frames.
pub fn auto_height_reveal(
    id: impl Into<ElementId>,
    measured_height: f32,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if scale <= 0.0 {
        return div().w_full().child(content).into_any_element();
    }
    let has_height = measured_height > 1.0;
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(div().w_full().flex_shrink_0().child(content))
        .with_animation(
            id,
            Animation::new(AUTO_HEIGHT).with_easing(out_quint()),
            move |el, delta| {
                let el = el.opacity(delta);
                if has_height && delta < 0.995 {
                    el.overflow_hidden()
                        .h(px((measured_height * delta).max(1.0)))
                } else {
                    el.relative().top(px(4.0 * scale * (1.0 - delta)))
                }
            },
        )
        .into_any_element()
}

/// Smooth height-collapse transition when a settled approval card folds into
/// a compact permanent single-line audit notice (Plan M2).
pub fn settled_collapse_reveal(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if scale <= 0.0 {
        return div().w_full().child(content).into_any_element();
    }
    div()
        .w_full()
        .child(content)
        .with_animation(
            id,
            Animation::new(MODERATE).with_easing(out_quint()),
            move |el, delta| {
                el.opacity(delta)
                    .relative()
                    .top(px(-6.0 * scale * (1.0 - delta)))
            },
        )
        .into_any_element()
}

/// Shared 6px live-status indicator dot with optional breathing pulse gated by
/// [`MotionPolicy`].
pub fn live_dot(
    id: impl Into<ElementId>,
    color: gpui::Rgba,
    policy: MotionPolicy,
) -> AnyElement {
    let dot = div().size(px(6.)).flex_none().rounded_full().bg(color);
    if travel_scale(policy) > 0.0 {
        dot.with_animation(
            id,
            Animation::new(PULSE).repeat().with_easing(pulsing_sine()),
            |el, t| el.opacity(0.45_f32.mul_add(t, 0.55)),
        )
        .into_any_element()
    } else {
        dot.into_any_element()
    }
}

/// Applies a FLIP vertical glide when `offset` is present and motion is active.
pub fn flip_row(
    id: impl Into<ElementId>,
    offset: Option<(u64, f32)>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if let Some((_, offset_px)) = offset
        && scale > 0.0
    {
        div()
            .child(content)
            .with_animation(
                id,
                Animation::new(FLIP).with_easing(flip_glide()),
                move |el, delta| {
                    el.relative().top(px(offset_px * scale * (1.0 - delta)))
                },
            )
            .into_any_element()
    } else {
        content.into_any_element()
    }
}

#[cfg(test)]
mod tests {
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
        assert!(
            (travel_scale(MotionPolicy::Reduced) - 0.0).abs() < f32::EPSILON
        );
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
                measure_height(
                    div().w_full().h(px(120.)),
                    self.measured.clone(),
                ),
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
            div().w(px(64.)).h(px(64.)).child(
                crate::icons::loader_circle().spinning(MotionPolicy::Full),
            )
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
}
