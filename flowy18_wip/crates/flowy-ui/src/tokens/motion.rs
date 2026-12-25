//! Motion tokens, Linger-inspired curves, arithmetic FLIP helpers, and
//! pre-measured height utilities shared across `flowy-app` and `flowy-studio`.
//!
//! Durations follow IBM Carbon's ladder for routine transitions plus tuned
//! windows for sidebar FLIP gliding, smooth height collapse, and conditional
//! breathing liveness.

use std::collections::HashMap;
use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Duration;

use gpui::{
    Animation, AnimationExt, AnyElement, App, Element, ElementId, Entity,
    IntoElement, ParentElement, Pixels, RenderOnce, Rgba, SpringAnimation,
    SpringConfig, Styled, Transformation, Window, div, px, radians,
};

use crate::icons::Icon;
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
/// Inline token paper-settle reveal duration.
const TOKEN_SETTLE: Duration = Duration::from_millis(190);
/// Composer sparkle nod / greeting gesture duration.
pub const SPARKLE_NOD: Duration = Duration::from_millis(320);
/// Brief post-send guard window before presenting the Stop control to prevent double-click cancellation.
pub const STOP_AFTER_SEND_GUARD: Duration = Duration::from_millis(400);

/// Animate ink and a hairline inside the existing hit area. The active
/// destination owns its own indicator, so never draw a second one over it.
pub fn navigation_hover(
    id: impl Into<ElementId>,
    button: crate::InteractiveDiv,
    theme: crate::ResolvedTheme,
    active: bool,
    policy: MotionPolicy,
) -> impl IntoElement {
    NavigationHover {
        id: id.into(),
        button,
        theme,
        active,
        policy,
    }
}

#[derive(IntoElement)]
struct NavigationHover {
    id: ElementId,
    button: crate::InteractiveDiv,
    theme: crate::ResolvedTheme,
    active: bool,
    policy: MotionPolicy,
}

impl RenderOnce for NavigationHover {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        use gpui::prelude::*;
        let hovered = window.use_keyed_state(
            (self.id.clone(), "nav-hover"),
            cx,
            |_, _| false,
        );
        let target = if *hovered.read(cx) && !self.active {
            1.
        } else {
            0.
        };
        let theme = self.theme;
        let button = self.button.relative().on_hover(move |inside, _, cx| {
            hovered.update(cx, |value, cx| {
                if *value != *inside {
                    *value = *inside;
                    cx.notify();
                }
            });
        });
        let paint = move |el: crate::InteractiveDiv, phase: f32| {
            if self.active {
                return el;
            }
            let t = phase.clamp(0., 1.);
            let ink = theme.muted().blend(theme.ink().opacity(t));
            let width = 0.46 * t;
            el.text_color(ink).when(t > 0., |el| {
                el.child(
                    div()
                        .debug_selector(|| "navigation-hover-line".to_owned())
                        .absolute()
                        .bottom(px(0.))
                        .left(gpui::relative((1. - width) * 0.5))
                        .w(gpui::relative(width))
                        .h(px(1.))
                        .bg(theme.ink().opacity(0.52 * t)),
                )
            })
        };
        if cx.reduce_motion() || travel_scale(self.policy) == 0. {
            paint(button, target).into_any_element()
        } else {
            button
                .with_spring(
                    (self.id, "nav-ink"),
                    SpringAnimation::new(spring_crit()).to(target),
                    paint,
                )
                .into_any_element()
        }
    }
}

/// Entrance travel in pixels. Fading alone is invisible on a dark surface;
/// movement is what the eye actually catches.
pub const ENTER_OFFSET: f32 = 8.;
/// Minimum composer editor height in logical pixels for [`soft_wrap_spring`].
pub const COMPOSER_MIN_HEIGHT: f32 = 48.0;
/// Maximum composer editor height in logical pixels for [`soft_wrap_spring`].
pub const COMPOSER_MAX_HEIGHT: f32 = 168.0;
const HOME_TO_CHAT_MAX_FLIP_PX: f32 = 48.0;
const SPARKLE_NOD_DEGREES: f32 = 15.0;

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

/// Strictly critically damped spring physics (`zeta = 1.0`, exact zero
/// overshoot) for geometric bounds, sliding indicators, charts, sliders, and
/// collapsible height interpolation.
#[must_use]
pub const fn spring_crit() -> SpringConfig {
    SpringConfig::new(400.0, 40.0, 1.0)
}

/// Fast critically damped spring (`omega_0 = 45 rad/s`, `zeta = 1.0`) for
/// navigation and composer height transitions (`~135–160ms`, zero overshoot).
pub(crate) const fn spring_fast_crit() -> SpringConfig {
    SpringConfig::new(2025.0, 90.0, 1.0)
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
pub fn stagger(index: u64, step_ms: u64, total: Duration) -> f32 {
    let delay = index as f32 * step_ms as f32;
    (delay / total.as_millis().max(1) as f32).min(0.75)
}

/// Pure arithmetic FLIP delta calculator for uniform-pitch lists.
///
/// When an item moves from index `old_idx` to `new_idx`, it starts offset by
/// `(old_idx - new_idx) * row_pitch` pixels and glides back to `0`.
#[must_use]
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

/// Shared 6px live-status indicator dot with a soft halo ring (static; 0 CPU
/// animation frames so long-running work never floods Windows UIA at 90 Hz).
pub fn live_dot(
    id: impl Into<ElementId>,
    color: gpui::Rgba,
    policy: MotionPolicy,
) -> AnyElement {
    let _ = (id.into(), policy);
    let halo = div()
        .absolute()
        .size(px(10.))
        .rounded_full()
        .bg(color.opacity(0.24));
    let core = div().size(px(6.)).flex_none().rounded_full().bg(color);
    div()
        .size(px(6.))
        .flex_none()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .child(halo)
        .child(core)
        .into_any_element()
}

/// Smoothly rotates an [`Icon`](crate::icons::Icon) to `target_radians` using
/// a persistent-ID snappy spring (`spring_snappy()`), preserving velocity
/// across mid-flight reversals.
///
/// Snaps directly to `target_radians` with zero spring callbacks under
/// [`MotionPolicy::Reduced`].
pub fn rotating_icon(
    id: impl Into<ElementId>,
    icon: crate::icons::Icon,
    target_radians: f32,
    policy: MotionPolicy,
) -> AnyElement {
    if travel_scale(policy) <= 0.0 {
        return icon
            .with_transformation(Transformation::rotate(radians(
                target_radians,
            )))
            .into_any_element();
    }
    icon.with_spring(
        id,
        SpringAnimation::new(spring_snappy()).to(target_radians),
        |icon, angle| {
            icon.with_transformation(Transformation::rotate(radians(angle)))
        },
    )
    .into_any_element()
}

/// Smoothly rotates `chevron_right` between collapsed (`0` rad) and expanded
/// (`PI / 2` rad) poses via [`rotating_icon`].
pub fn rotating_chevron(
    id: impl Into<ElementId>,
    expanded: bool,
    size: gpui::Pixels,
    policy: MotionPolicy,
) -> AnyElement {
    let target = if expanded { FRAC_PI_2 } else { 0.0 };
    rotating_icon(
        id,
        crate::icons::chevron_right().size(size).flex_none(),
        target,
        policy,
    )
}

#[derive(gpui::IntoElement)]
struct CollapsibleReveal {
    id: ElementId,
    expanded: bool,
    measured: Entity<f32>,
    estimated_height: f32,
    policy: MotionPolicy,
    content: AnyElement,
}

impl RenderOnce for CollapsibleReveal {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if travel_scale(self.policy) <= 0.0 {
            if self.expanded {
                return div()
                    .w_full()
                    .child(measure_height(
                        div().w_full().child(self.content),
                        self.measured,
                    ))
                    .into_any_element();
            }
            return div()
                .w_full()
                .h(px(0.))
                .overflow_hidden()
                .into_any_element();
        }

        let measured_h = *self.measured.read(cx);
        let target_h = if measured_h > 1.0 {
            measured_h
        } else {
            self.estimated_height.max(0.0)
        };
        let target_phase = if self.expanded { 1.0_f32 } else { 0.0_f32 };
        let expanded = self.expanded;
        let measured = self.measured;
        let content = self.content;

        div()
            .w_full()
            .flex()
            .flex_col()
            .with_spring(
                self.id,
                SpringAnimation::new(spring_crit()).to(target_phase),
                move |el, phase| {
                    if !expanded && phase <= 0.005 {
                        return el.h(px(0.)).overflow_hidden();
                    }
                    let clamped = phase.clamp(0.0, 1.0);
                    let el = el.opacity(clamped);
                    let inner = div().w_full().flex_shrink_0().child(
                        measure_height(div().w_full().child(content), measured),
                    );
                    if expanded && phase >= 0.995 {
                        el.child(inner)
                    } else {
                        el.overflow_hidden()
                            .h(px((target_h * clamped).max(0.0)))
                            .child(inner)
                    }
                },
            )
            .into_any_element()
    }
}

/// Bidirectional, mid-flight interruptible collapsible container driven by
/// [`spring_crit()`].
///
/// Uses `measured` once populated (`> 1.0px`) and falls back to
/// `estimated_height` so the first expand glides smoothly from `0` without
/// jumping. Unmounts children completely once collapsed (`!expanded && phase <= 0.005`,
/// or immediately when `!expanded` under [`MotionPolicy::Reduced`]) to eliminate
/// focus and UIA leaks, and releases `.h(...)` / `.overflow_hidden()` once
/// settled open (`expanded && phase >= 0.995`). Place inner top spacing inside
/// `content` rather than parent flex `gap` so collapsed height stays `0px`.
pub fn collapsible_reveal(
    id: impl Into<ElementId>,
    expanded: bool,
    measured: Entity<f32>,
    estimated_height: f32,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    CollapsibleReveal {
        id: id.into(),
        expanded,
        measured,
        estimated_height,
        policy,
        content: content.into_any_element(),
    }
    .into_any_element()
}

/// Directional horizontal view/tab reveal (`MODERATE` 240ms + `out_quint()`).
///
/// Travels from `ENTER_OFFSET * direction_sign` under [`MotionPolicy::Full`]
/// and degrades to a pure opacity fade with zero spatial travel under
/// [`MotionPolicy::Reduced`].
pub fn view_transition_reveal(
    id: impl Into<ElementId>,
    direction_sign: f32,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    div()
        .w_full()
        .child(content)
        .with_animation(
            id,
            Animation::new(MODERATE).with_easing(out_quint()),
            move |el, delta| {
                let el = el.opacity(delta.clamp(0.0, 1.0));
                if scale > 0.0 {
                    el.relative().left(px(ENTER_OFFSET
                        * direction_sign
                        * scale
                        * (1.0 - delta)))
                } else {
                    el
                }
            },
        )
        .into_any_element()
}

/// Inline counter/pill roll reveal (`COUNTER_ROLL` 180ms + `out_quint()`).
///
/// Pairs opacity fade with subtle `4px` upward settle under
/// [`MotionPolicy::Full`], degrading to a pure opacity fade with zero spatial
/// travel under [`MotionPolicy::Reduced`].
pub fn counter_roll_reveal(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(COUNTER_ROLL).with_easing(out_quint()),
            move |el, delta| {
                let el = el.opacity(delta.clamp(0.0, 1.0));
                if scale > 0.0 {
                    el.relative().top(px(4.0 * scale * (1.0 - delta)))
                } else {
                    el
                }
            },
        )
        .into_any_element()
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

/// Applies a FLIP horizontal glide driven by [`FlipState`] when `offset` is
/// present and motion is active (e.g. closing gaps in an attachment tray row).
pub fn horizontal_flip_row(
    id: impl Into<ElementId>,
    offset: Option<(u64, f32)>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if let Some((epoch, offset_px)) = offset
        && scale > 0.0
        && offset_px.is_finite()
        && offset_px.abs() >= 0.5
    {
        let keyed_id: ElementId =
            (id.into(), gpui::SharedString::from(epoch.to_string())).into();
        div()
            .child(content)
            .with_animation(
                keyed_id,
                Animation::new(FLIP).with_easing(flip_glide()),
                move |el, delta| {
                    el.relative().left(px(offset_px * scale * (1.0 - delta)))
                },
            )
            .into_any_element()
    } else {
        content.into_any_element()
    }
}

/// Gentle zero-overshoot `15°` nod on a sparkle [`Icon`] (`0 -> 15° -> 0` over
/// [`SPARKLE_NOD`]). Renders statically with zero animation frames under
/// [`MotionPolicy::Reduced`].
pub fn sparkle_nod(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    icon: Icon,
) -> AnyElement {
    if travel_scale(policy) <= 0.0 {
        return icon.into_any_element();
    }
    let peak_rad = SPARKLE_NOD_DEGREES.to_radians();
    icon.with_animation(
        id,
        Animation::new(SPARKLE_NOD).with_easing(pulsing_sine()),
        move |el, t| {
            el.with_transformation(Transformation::rotate(radians(
                t * peak_rad,
            )))
        },
    )
    .into_any_element()
}

/// Monotonic text crossfade with subtle vertical arrival (`4px -> 0`) so text
/// swaps remain legible on dark surfaces without bounce.
pub fn text_crossfade(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if scale <= 0.0 {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(FAST).with_easing(out_quint()),
            move |el, delta| {
                el.opacity(delta)
                    .relative()
                    .top(px(4.0 * scale * (1.0 - delta)))
            },
        )
        .into_any_element()
}

/// Crisp `190ms` paper-settle reveal when a new inline token pill lands in the
/// composer (`opacity 0.35 -> 1.0`, `2px -> 0` settle, zero overshoot).
pub fn token_settle(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if scale <= 0.0 {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(TOKEN_SETTLE).with_easing(out_quint()),
            move |el, delta| {
                el.opacity(0.65_f32.mul_add(delta, 0.35))
                    .relative()
                    .top(px(2.0 * scale * (1.0 - delta)))
            },
        )
        .into_any_element()
}

/// Brief warm border pulse when an inline token is revived via Undo (`Ctrl+Z`).
///
/// Uses a crisp `1px` border fade (`0 -> 0.65 -> 0`) with zero glow halo or
/// bounce, painted as an inset absolute overlay so the wrapped inline pill
/// preserves identical layout width and height across [`MotionPolicy::Full`]
/// and [`MotionPolicy::Reduced`].
pub fn token_revive(
    id: impl Into<ElementId>,
    border_tint: Rgba,
    corner_radius: Pixels,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    if travel_scale(policy) <= 0.0 {
        return content.into_any_element();
    }
    div()
        .relative()
        .child(content)
        .child(
            div()
                .absolute()
                .inset_0()
                .rounded(corner_radius)
                .border_1()
                .with_animation(
                    id,
                    Animation::new(MODERATE).with_easing(pulsing_sine()),
                    move |el, t| el.border_color(border_tint.opacity(0.65 * t)),
                ),
        )
        .into_any_element()
}

/// Clamps a measured composer content height into the bounded soft-wrap range
/// between [`COMPOSER_MIN_HEIGHT`] and [`COMPOSER_MAX_HEIGHT`] (`48..=168px`).
const fn clamp_composer_height(target_height_px: f32) -> f32 {
    if target_height_px.is_finite() {
        target_height_px.clamp(COMPOSER_MIN_HEIGHT, COMPOSER_MAX_HEIGHT)
    } else {
        COMPOSER_MIN_HEIGHT
    }
}

/// Smoothly springs the composer editor shell height across soft-wrap line
/// changes within `48..=168px` using a critically damped spring (`~135–160ms`).
///
/// Always applies a definite `.h(px(..))` so `Textarea`'s inner `h_full()`
/// never collapses, and snaps immediately with zero spring frames under
/// [`MotionPolicy::Reduced`].
pub fn soft_wrap_spring(
    id: impl Into<ElementId>,
    target_height_px: f32,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let clamped = clamp_composer_height(target_height_px);
    if travel_scale(policy) <= 0.0 {
        return div()
            .w_full()
            .h(px(clamped))
            .child(content)
            .into_any_element();
    }
    div()
        .w_full()
        .child(content)
        .with_spring(
            id,
            SpringAnimation::new(spring_fast_crit())
                .to(clamped)
                .with_epsilon(0.35),
            |el, height| el.h(px(clamp_composer_height(height))),
        )
        .into_any_element()
}

/// Upward launch cue for the composer send arrow (`0 -> -5px -> 0` over
/// [`FAST`]) that returns cleanly to rest without overshoot.
pub fn send_launch(
    id: impl Into<ElementId>,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    if scale <= 0.0 {
        return content.into_any_element();
    }
    div()
        .child(content)
        .with_animation(
            id,
            Animation::new(FAST).with_easing(pulsing_sine()),
            move |el, t| el.relative().top(px(-5.0 * scale * t)),
        )
        .into_any_element()
}

/// Bounded vertical FLIP transition for handing the shared composer surface
/// from Home draft mode into `ActiveChat` mode (`|delta| <= 48px`).
pub fn home_to_chat_flip(
    id: impl Into<ElementId>,
    delta_y_px: f32,
    policy: MotionPolicy,
    content: impl IntoElement,
) -> AnyElement {
    let scale = travel_scale(policy);
    let clamped = if delta_y_px.is_finite() {
        delta_y_px.clamp(-HOME_TO_CHAT_MAX_FLIP_PX, HOME_TO_CHAT_MAX_FLIP_PX)
    } else {
        0.0
    };
    let wrapper = div()
        .w_full()
        .min_w_0()
        .flex()
        .justify_center()
        .child(content);
    if scale <= 0.0 || clamped.abs() < 0.5 {
        return wrapper.into_any_element();
    }
    wrapper
        .with_animation(
            id,
            Animation::new(FLIP).with_easing(flip_glide()),
            move |el, delta| {
                el.relative().top(px(clamped * scale * (1.0 - delta)))
            },
        )
        .into_any_element()
}

#[cfg(test)]
#[path = "motion_tests.rs"]
mod tests;
