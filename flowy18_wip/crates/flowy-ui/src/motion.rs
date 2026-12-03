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
/// Vector stroke-draw animation duration for [`crate::drawn_icon::DrawnIcon`] hover playback.
pub const DRAW_STROKE: Duration = Duration::from_millis(280);
/// Minimum pointer-leave duration before [`crate::drawn_icon::DrawnIcon`] re-arms hover playback.
pub(crate) const DRAW_ICON_REARM_COOLDOWN: Duration =
    Duration::from_millis(120);
/// Inline token paper-settle reveal duration.
const TOKEN_SETTLE: Duration = Duration::from_millis(190);
/// Composer sparkle nod / greeting gesture duration.
pub const SPARKLE_NOD: Duration = Duration::from_millis(320);
/// Brief post-send guard window before presenting the Stop control to prevent double-click cancellation.
pub const STOP_AFTER_SEND_GUARD: Duration = Duration::from_millis(400);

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
/// composer height transitions (`~135–160ms`, zero overshoot).
const fn spring_composer_height() -> SpringConfig {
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
            SpringAnimation::new(spring_composer_height())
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
        assert_eq!(DRAW_STROKE.as_millis(), 280);
        assert_eq!(DRAW_ICON_REARM_COOLDOWN.as_millis(), 120);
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
        assert!(
            (*recorded.last().expect("recorded final") - 1.0).abs() <= 0.005
        );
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
            use gpui::{
                InteractiveElement as _, StatefulInteractiveElement as _,
            };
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
            assert_eq!(
                visible, 1,
                "expanded state must render interactive child"
            );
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
        let (_full_view, full_cx) =
            cx.add_window_view(|_, _| RevealAnimHarness {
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
        let (_red_view, red_cx) =
            cx.add_window_view(|_, _| RevealAnimHarness {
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
            full_bounds:
                std::rc::Rc<std::cell::Cell<Option<gpui::Bounds<Pixels>>>>,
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
        let reduced =
            reduced_bounds.get().expect("reduced token_revive measured");
        assert_eq!(full.size, gpui::size(px(72.), px(20.)));
        assert_eq!(reduced.size, gpui::size(px(72.), px(20.)));
        assert_eq!(full.size, reduced.size);
    }
}
