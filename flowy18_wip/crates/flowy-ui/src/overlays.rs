//! Window-scoped overlay presentation and focus lifetime.
//!
//! The host stores presentation metadata only. Its close events are requests:
//! the application owns the business state and confirms closure by rendering
//! the next scope (or `None`). Popovers use measured window coordinates.

use crate::backdrop_blur::{BackdropBlurCache, supports_backdrop_capture};
use crate::{InteractiveDiv, ResolvedTheme, ThemeState, UiContext};
use gpui::{
    Anchor, AnyElement, App, Bounds, Context, Div, ElementId, Entity,
    EventEmitter, FocusHandle, InputPreference, IntoElement, KeyDownEvent,
    KeystrokeEvent, ObjectFit, ParentElement, Pixels, Point, RenderImage, Role,
    SharedString, Stateful, Subscription, WeakEntity, WeakFocusHandle, Window,
    WindowId, accesskit, anchored, deferred, div, img, point, prelude::*, px,
    size,
};
use gpui_kit::base::TestSupportExt as _;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

type TooltipDismiss = Rc<dyn Fn(&mut Window, &mut App)>;
type ModalCloseHandler =
    Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static>;

/// Guaranteed safety margin around centered modal shells on all four edges.
pub const MODAL_VIEWPORT_INSET: Pixels = px(24.);
/// Standard top header height for [`ModalShell`] and [`SplitModalShell`].
pub const MODAL_HEADER_HEIGHT: Pixels = px(56.);
/// Fixed left navigation rail width for [`SplitModalShell`].
pub const SPLIT_MODAL_RAIL_WIDTH: Pixels = px(224.);
/// Default stable height for [`SplitModalShell`] so tab switches never jump.
pub const SPLIT_MODAL_DEFAULT_HEIGHT: Pixels = px(640.);

/// Standard modal width tiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalSize {
    /// Compact confirmation, rename, and single-input dialogs (`460px`).
    Compact,
    /// Standard form and import dialogs (`640px`).
    #[default]
    Medium,
    /// Wide split-pane modals such as Settings, Skills, and previews (`960px`).
    Large,
}

impl ModalSize {
    #[must_use]
    pub const fn max_width(self) -> Pixels {
        match self {
            Self::Compact => px(460.),
            Self::Medium => px(640.),
            Self::Large => px(960.),
        }
    }
}

fn modal_shadow(theme: ResolvedTheme) -> Vec<gpui::BoxShadow> {
    let base = gpui::rgb(0x000a_0a09);
    let (ambient, key) = if theme.dark {
        (0.42, 0.28)
    } else {
        (0.14, 0.08)
    };
    vec![
        gpui::BoxShadow {
            color: base.opacity(ambient).into(),
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(-8.),
            inset: false,
        },
        gpui::BoxShadow {
            color: base.opacity(key).into(),
            offset: point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(-2.),
            inset: false,
        },
    ]
}

fn popover_shadow(theme: ResolvedTheme) -> Vec<gpui::BoxShadow> {
    let base = gpui::rgb(0x000a_0a09);
    let (ambient, key) = if theme.dark {
        (0.38, 0.24)
    } else {
        (0.12, 0.06)
    };
    vec![
        gpui::BoxShadow {
            color: base.opacity(ambient).into(),
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(-4.),
            inset: false,
        },
        gpui::BoxShadow {
            color: base.opacity(key).into(),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(-1.),
            inset: false,
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Escape,
    Outside,
    AnchorRemoved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    CloseRequested {
        scope: SharedString,
        reason: CloseReason,
    },
}

#[derive(Debug)]
struct FocusScope {
    id: SharedString,
    root: FocusHandle,
    restore: Option<WeakFocusHandle>,
}

#[derive(Clone, Copy, Debug)]
struct MeasuredAnchor {
    bounds: Bounds<Pixels>,
    frame: u64,
    /// Point-based anchors (e.g. right-click context menus) stay valid across
    /// frames until the active popup closes, rather than requiring a trigger
    /// element to prepaint on every frame.
    sticky: bool,
}

/// One instance belongs to one window through [`UiContext`].
pub struct OverlayHost {
    window: Option<WindowId>,
    modal: Option<FocusScope>,
    popup: Option<FocusScope>,
    fallback: Option<WeakFocusHandle>,
    anchors: HashMap<SharedString, MeasuredAnchor>,
    frame: u64,
    key_subscription: Option<Subscription>,
    tooltip_dismiss: Option<(u64, TooltipDismiss)>,
    theme: Option<WeakEntity<ThemeState>>,
    backdrop: BackdropBlurCache,
}

impl std::fmt::Debug for OverlayHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OverlayHost")
            .field("window", &self.window)
            .field("modal", &self.modal)
            .field("popup", &self.popup)
            .field("backdrop_pending", &self.backdrop.is_capture_pending())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<OverlayEvent> for OverlayHost {}

impl OverlayHost {
    pub fn new(_: &mut Context<'_, Self>) -> Self {
        Self {
            window: None,
            modal: None,
            popup: None,
            fallback: None,
            anchors: HashMap::new(),
            frame: 0,
            key_subscription: None,
            tooltip_dismiss: None,
            theme: None,
            backdrop: BackdropBlurCache::new(),
        }
    }

    pub(crate) fn attach_theme(&mut self, theme: WeakEntity<ThemeState>) {
        self.theme = Some(theme);
    }

    fn current_dark(&self, cx: &App) -> bool {
        self.theme
            .as_ref()
            .and_then(WeakEntity::upgrade)
            .is_some_and(|theme| theme.read(cx).resolved().dark)
    }

    /// Returns the cached blurred modal backdrop snapshot if valid for `dark`
    /// and no clean-frame capture is currently pending.
    pub(crate) fn modal_backdrop(
        &self,
        dark: bool,
    ) -> Option<Arc<RenderImage>> {
        self.backdrop.snapshot_for_theme(dark)
    }

    /// Returns `true` during the single clean frame between dismissing a popup
    /// and capturing the unobstructed background for a modal.
    pub(crate) const fn modal_backdrop_pending(&self) -> bool {
        self.backdrop.is_capture_pending()
    }

    fn complete_pending_backdrop_capture(
        &mut self,
        expected_gen: u64,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.backdrop.is_pending_generation(expected_gen) {
            return;
        }
        if self.modal.is_none() {
            self.backdrop.clear(window, cx);
            return;
        }
        let dark = self.current_dark(cx);
        self.backdrop
            .complete_pending_capture(expected_gen, dark, window, cx);
        window.refresh();
        cx.notify();
    }

    pub fn install(entity: &Entity<Self>, cx: &mut App) {
        let weak = entity.downgrade();
        let subscription = cx.intercept_keystrokes(move |event, window, cx| {
            let _ =
                weak.update(cx, |host, cx| host.intercept(event, window, cx));
        });
        entity.update(cx, |host, _| host.key_subscription = Some(subscription));
    }

    /// Call once at the window root before rendering triggers and floating
    /// surfaces. A one-frame grace period lets an opening surface use the
    /// trigger's last measurement before this frame has been prepainted.
    pub fn begin_frame(&mut self, window: &Window) {
        self.window = Some(window.window_handle().window_id());
        self.frame = self.frame.wrapping_add(1);
        let frame = self.frame;
        self.anchors.retain(|_, anchor| {
            anchor.sticky || frame.wrapping_sub(anchor.frame) <= 2
        });
        self.tooltip_dismiss = None;
    }

    /// A visible information tooltip consumes Escape before its parent scope.
    pub(crate) fn register_tooltip(&mut self, dismiss: TooltipDismiss) {
        self.tooltip_dismiss = Some((self.frame, dismiss));
    }

    pub fn set_fallback_focus(&mut self, focus: &FocusHandle) {
        self.fallback = Some(focus.downgrade());
    }

    /// Synchronizes confirmed business state; it never closes a dialog by
    /// itself. Opening a different modal discards a child popup.
    pub fn set_modal(
        &mut self,
        scope: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.set_modal_with_restore(scope, None, window, cx);
    }

    /// Synchronizes confirmed modal state with an optional explicit focus
    /// restoration target.
    ///
    /// Pass `Some(focus)` when opening (or closing) a modal whose return focus
    /// cannot be inferred solely from `window.focused(cx)` (for example,
    /// opening `PreviewPanel` from a non-focused list card). `OverlayHost`
    /// remains the single owner of focus restoration so host views do not need
    /// to call `return_focus.focus(...)` synchronously and race with
    /// `restore_after_paint`.
    pub fn set_modal_with_restore(
        &mut self,
        scope: Option<SharedString>,
        restore_focus: Option<&FocusHandle>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.set_modal_with_options(scope, restore_focus, true, window, cx);
    }

    /// Synchronizes confirmed modal/drawer state with explicit focus
    /// restoration and backdrop capture control.
    ///
    /// Pass `capture_backdrop = false` for inline drawers that use focus
    /// trapping without a full-window [`ModalShell`] backdrop (e.g.
    /// `board-inspector-drawer`), avoiding redundant desktop capture and GPU
    /// atlas uploads while clearing any prior backdrop snapshot.
    pub fn set_modal_with_options(
        &mut self,
        scope: Option<SharedString>,
        restore_focus: Option<&FocusHandle>,
        capture_backdrop: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.window = Some(window.window_handle().window_id());
        let dark = self.current_dark(cx);
        if self.modal.as_ref().map(|s| &s.id) == scope.as_ref() {
            if let (Some(modal), Some(focus)) =
                (self.modal.as_mut(), restore_focus)
            {
                modal.restore = Some(focus.downgrade());
            }
            if !capture_backdrop {
                self.backdrop.clear(window, cx);
            } else if self.modal.is_some() {
                self.backdrop.invalidate_if_stale(dark, window, cx);
            }
            return;
        }
        let had_popup = self.popup.is_some();
        self.popup = None;
        self.anchors.retain(|_, anchor| !anchor.sticky);
        let old = self.modal.take();
        if let Some(id) = scope {
            let was_modal_open = old.is_some();
            let restore = restore_focus
                .map(FocusHandle::downgrade)
                .or_else(|| old.and_then(|old| old.restore))
                .or_else(|| window.focused(cx).map(|focus| focus.downgrade()));
            let root = cx.focus_handle().tab_stop(true);
            self.modal = Some(FocusScope {
                id,
                root: root.clone(),
                restore,
            });
            if !capture_backdrop {
                self.backdrop.clear(window, cx);
            } else if was_modal_open {
                // Switching directly between modals retains the cached blur
                // while viewport & theme still match, and drops stale GPU
                // atlas textures cleanly otherwise.
                self.backdrop.invalidate_if_stale(dark, window, cx);
            } else if had_popup && supports_backdrop_capture(window) {
                // Hostile popup-to-modal transition (e.g. Avatar Menu ->
                // Settings): keep Frame N+1 visually clear so the OS window
                // presents a popup-free, modal-free frame, then capture clean
                // Frame N+1 on Frame N+2 before revealing the modal and blur.
                let expected_gen =
                    self.backdrop.begin_pending_capture(window, cx);
                let weak = cx.weak_entity();
                window.on_next_frame(move |window, cx| {
                    let _ = weak.update(cx, |host, cx| {
                        host.complete_pending_backdrop_capture(
                            expected_gen,
                            window,
                            cx,
                        );
                    });
                });
            } else if supports_backdrop_capture(window) {
                // Direct modal open (`None -> Some` with no active popup):
                // DWM still holds clean Frame N before Frame N+1 paints.
                self.backdrop.capture_now(dark, false, window, cx);
            } else {
                self.backdrop.clear(window, cx);
            }
            focus_after_paint(root, cx.weak_entity(), window, cx);
        } else if let Some(old) = old {
            self.backdrop.clear(window, cx);
            let restore = restore_focus
                .map(FocusHandle::downgrade)
                .or(old.restore)
                .or_else(|| self.fallback.clone());
            restore_after_paint(
                restore,
                cx.weak_entity(),
                self.active_scope(),
                window,
                cx,
            );
        } else {
            self.backdrop.clear(window, cx);
        }
        cx.notify();
    }

    /// Overrides the focus target restored when the currently active modal
    /// closes. Has no effect when no modal scope is active.
    pub fn set_modal_restore_focus(&mut self, focus: &FocusHandle) {
        if let Some(modal) = self.modal.as_mut() {
            modal.restore = Some(focus.downgrade());
        }
    }

    /// Synchronizes a focus-taking menu/popover. Information-only hover cards
    /// need only [`popover`] and should leave this scope empty.
    pub fn set_popup(
        &mut self,
        scope: Option<SharedString>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.window = Some(window.window_handle().window_id());
        if scope.is_some() && self.backdrop.is_capture_pending() {
            log::debug!(
                "overlays: ignoring popup open while backdrop clean-frame capture is pending"
            );
            return;
        }
        if self.popup.as_ref().map(|s| &s.id) == scope.as_ref() {
            return;
        }
        let old = self.popup.take();
        if let Some(id) = scope {
            let restore = old
                .and_then(|old| old.restore)
                .or_else(|| window.focused(cx).map(|focus| focus.downgrade()));
            let root = cx.focus_handle().tab_stop(true);
            self.popup = Some(FocusScope {
                id,
                root: root.clone(),
                restore,
            });
            focus_after_paint(root, cx.weak_entity(), window, cx);
        } else if let Some(old) = old {
            self.anchors.retain(|_, anchor| !anchor.sticky);
            restore_after_paint(
                old.restore
                    .or_else(|| self.modal.as_ref().map(|s| s.root.downgrade()))
                    .or_else(|| self.fallback.clone()),
                cx.weak_entity(),
                self.active_scope(),
                window,
                cx,
            );
        }
        cx.notify();
    }

    pub fn modal_focus(&self) -> Option<FocusHandle> {
        self.modal.as_ref().map(|scope| scope.root.clone())
    }

    pub fn popup_focus(&self) -> Option<FocusHandle> {
        self.popup.as_ref().map(|scope| scope.root.clone())
    }

    pub const fn modal_active(&self) -> bool {
        self.modal.is_some()
    }

    pub fn active_scope(&self) -> Option<SharedString> {
        self.popup
            .as_ref()
            .or(self.modal.as_ref())
            .map(|scope| scope.id.clone())
    }

    pub fn request_close(
        &self,
        reason: CloseReason,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(scope) = self.active_scope() {
            cx.emit(OverlayEvent::CloseRequested { scope, reason });
        }
    }

    fn validate_anchor(
        &self,
        scope: SharedString,
        anchor: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .anchors
            .get(anchor)
            .is_none_or(|anchor| !anchor.sticky && anchor.frame != self.frame)
        {
            cx.emit(OverlayEvent::CloseRequested {
                scope,
                reason: CloseReason::AnchorRemoved,
            });
        }
    }

    pub fn anchor_bounds(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.anchors.get(id).map(|anchor| anchor.bounds)
    }

    /// Registers a sticky 1x1px anchor at an explicit window coordinate (for
    /// pointer-triggered context menus). Replaces any previous sticky anchor
    /// and is cleared automatically when the active popup closes or a modal opens.
    pub fn set_point_anchor(
        &mut self,
        id: impl Into<SharedString>,
        position: Point<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let id = id.into();
        let bounds = Bounds {
            origin: position,
            size: size(px(1.), px(1.)),
        };
        self.anchors.retain(|_, anchor| !anchor.sticky);
        self.anchors.insert(
            id,
            MeasuredAnchor {
                bounds,
                frame: self.frame,
                sticky: true,
            },
        );
        cx.notify();
    }

    /// Purges any sticky point anchors (called when opening a trigger-anchored
    /// popover so previous right-click anchors never linger).
    pub fn clear_point_anchors(&mut self, cx: &mut Context<'_, Self>) {
        let before = self.anchors.len();
        self.anchors.retain(|_, anchor| !anchor.sticky);
        if self.anchors.len() != before {
            cx.notify();
        }
    }

    fn measure_anchor(
        &mut self,
        id: SharedString,
        bounds: Bounds<Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let changed = self
            .anchors
            .get(&id)
            .is_none_or(|anchor| anchor.bounds != bounds);
        self.anchors.insert(
            id,
            MeasuredAnchor {
                bounds,
                frame: self.frame,
                sticky: false,
            },
        );
        if changed {
            cx.notify();
        }
    }

    fn intercept(
        &self,
        event: &KeystrokeEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.window != Some(window.window_handle().window_id()) {
            return;
        }
        // The platform's character preference includes IME/AltGr input. Never
        // turn it into a dismiss or navigation shortcut.
        if event.input_preference == InputPreference::CharacterInput {
            return;
        }
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control
            || modifiers.alt
            || modifiers.platform
            || modifiers.function
        {
            return;
        }
        if event.keystroke.key == "escape"
            && let Some((frame, dismiss)) = &self.tooltip_dismiss
            && *frame == self.frame
        {
            dismiss(window, cx);
            cx.stop_propagation();
            return;
        }
        let Some(scope) = self.popup.as_ref().or(self.modal.as_ref()) else {
            return;
        };
        match event.keystroke.key.as_str() {
            "escape" => {
                self.request_close(CloseReason::Escape, cx);
                cx.stop_propagation();
            }
            "tab" => {
                cycle_within(&scope.root, modifiers.shift, window, cx);
                cx.stop_propagation();
            }
            _ => {
                // A just-opened overlay may not yet have a rendered focus
                // path. Consume that key instead of activating the old view.
                if !scope.root.contains_focused(window, cx) {
                    scope.root.focus(window, cx);
                    cx.stop_propagation();
                }
            }
        }
    }
}

fn focus_after_paint(
    root: FocusHandle,
    host: WeakEntity<OverlayHost>,
    window: &Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        let Some(entity) = host.upgrade() else {
            return;
        };
        let state = entity.read(cx);
        let active = state.popup_focus().or_else(|| state.modal_focus());
        if active.as_ref() != Some(&root) {
            return;
        }
        root.focus(window, cx);
        window.on_next_frame(move |window, cx| {
            let Some(entity) = host.upgrade() else {
                return;
            };
            let state = entity.read(cx);
            let active = state.popup_focus().or_else(|| state.modal_focus());
            if active.as_ref() == Some(&root) {
                cycle_within(&root, false, window, cx);
            }
        });
    });
}

fn restore_after_paint(
    restore: Option<WeakFocusHandle>,
    host: WeakEntity<OverlayHost>,
    expected: Option<SharedString>,
    window: &Window,
    cx: &mut App,
) {
    window.defer(cx, move |window, cx| {
        let Some(entity) = host.upgrade() else {
            return;
        };
        if entity.read(cx).active_scope() != expected {
            return;
        }
        if let Some(focus) = restore.and_then(|focus| focus.upgrade()) {
            focus.focus(window, cx);
        } else {
            window.focus_next(cx);
        }
    });
}

/// Focus traversal is derived from GPUI's last painted tab stops, which also
/// includes native editable text. The container remains a safe fallback when
/// every descendant is disabled. Only the final focus receives key dispatch.
fn cycle_within(
    root: &FocusHandle,
    reverse: bool,
    window: &mut Window,
    cx: &mut App,
) {
    if !root.contains_focused(window, cx) {
        root.focus(window, cx);
    }
    let origin = window.focused(cx);
    let mut visited = Vec::new();
    loop {
        if reverse {
            window.focus_prev(cx);
        } else {
            window.focus_next(cx);
        }
        let Some(focused) = window.focused(cx) else {
            break;
        };
        if visited.contains(&focused) {
            break;
        }
        visited.push(focused.clone());
        if focused != *root && root.contains_focused(window, cx) {
            return;
        }
        if origin.as_ref() == Some(&focused) && focused != *root {
            break;
        }
    }
    root.focus(window, cx);
}

fn modal_layer_chrome(
    id: impl Into<ElementId>,
    ui: &UiContext,
) -> Stateful<Div> {
    let host = ui.overlays.downgrade();
    div()
        .id(id)
        .occlude()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_mouse_down(
            gpui::MouseButton::Left,
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = host.update(cx, |host, cx| {
                    host.request_close(CloseReason::Outside, cx);
                });
                cx.stop_propagation();
            },
        )
}

fn modal_center_slot(content: impl IntoElement) -> Div {
    div()
        .relative()
        .size_full()
        .p(MODAL_VIEWPORT_INSET)
        .flex()
        .items_center()
        .justify_center()
        .child(content)
}

/// Full-window modal presentation with scrim, `24px` inset, and centering.
///
/// Handles outside-click dismissal. The panel `.occlude()`s so the scrim is
/// not hovered for clicks inside the dialog; business state stays in the app.
pub fn modal_layer(
    id: impl Into<ElementId>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    content: impl IntoElement,
) -> Stateful<Div> {
    modal_layer_chrome(id, ui)
        .bg(theme.scrim())
        .child(modal_center_slot(content))
}

/// Base panel; callers supply header, scroll body and actions as children.
pub fn dialog(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Stateful<Div> {
    let focus = ui.overlays.read(cx).modal_focus();
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(label)
        .key_context("FlowyDialog")
        .when_some(focus, |panel, focus| {
            panel.track_focus(&focus).tab_stop(true)
        })
        .relative()
        .bg(theme.card())
        .text_color(theme.ink())
        .rounded(theme.modal_radius())
        .border_1()
        .border_color(theme.modal_border())
        .shadow(modal_shadow(*theme))
        // Occlude so the backdrop's outside-click handler is not hovered.
        // Do not `stop_propagation` on mouse down: that races window-scoped
        // `TextSelectionLayer` in the bubble phase and makes dialog copy
        // (settings labels, etc.) undraggable.
        .occlude()
}

fn fade_in_element<E: gpui::Element + Sized>(
    element: E,
    id: ElementId,
    animate: bool,
    animator: impl Fn(E, f32) -> E + 'static,
) -> AnyElement {
    if animate {
        gpui::AnimationExt::with_animation(
            element,
            id,
            gpui::Animation::new(crate::motion::FAST)
                .with_easing(crate::motion::entrance()),
            animator,
        )
        .into_any_element()
    } else {
        element.into_any_element()
    }
}

fn resolved_modal_backdrop(
    host: &OverlayHost,
    theme: ResolvedTheme,
    stacked: bool,
) -> (Option<Arc<RenderImage>>, bool, gpui::Rgba) {
    let backdrop = if stacked {
        None
    } else {
        host.modal_backdrop(theme.dark)
    };
    let pending_capture = !stacked && host.modal_backdrop_pending();
    let scrim_color = if backdrop.is_some() {
        theme.scrim_over_blur()
    } else {
        theme.scrim()
    };
    (backdrop, pending_capture, scrim_color)
}

fn animate_modal_layer(
    layer_id: ElementId,
    panel_id: ElementId,
    panel: Stateful<Div>,
    theme: ResolvedTheme,
    stacked: bool,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let (backdrop, pending_capture, scrim_color) =
        resolved_modal_backdrop(ui.overlays.read(cx), theme, stacked);

    if pending_capture {
        // Hold the entire modal layer visually transparent for Frame N+1 so
        // the OS window presents a popup-free & modal-free surface before
        // Frame N+2 captures the blurred backdrop. Keep `panel` mounted so
        // focus registration (`focus_after_paint`) stays deterministic.
        return modal_layer_chrome(layer_id, ui)
            .opacity(0.0)
            .child(modal_center_slot(panel))
            .into_any_element();
    }

    let animate = crate::motion::travel_scale(theme.motion_policy()) > 0.0;
    let animated_panel = if animate {
        gpui::AnimationExt::with_spring(
            panel,
            (panel_id, "spring"),
            gpui::SpringAnimation::new(crate::motion::spring_sheet())
                .to(1.0_f32)
                .from(0.0_f32),
            |el, phase| {
                el.opacity(phase.clamp(0.0, 1.0))
                    .relative()
                    .top(px(16.0 * (1.0 - phase)))
            },
        )
        .into_any_element()
    } else {
        panel.into_any_element()
    };

    // Keep the child slot structure identical (`blur-slot` -> `scrim` ->
    // `modal_center_slot`) whether a blurred snapshot is active or we fall
    // back to solid `theme.scrim()` so live resize / theme toggles never shift
    // `(layer_id, "scrim")`'s element path and replay its 150ms fade-in.
    let blur_slot = div()
        .id((layer_id.clone(), "blur-slot"))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .when_some(backdrop, |slot, snapshot| {
            let backdrop_img = img(snapshot)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Fill);
            slot.child(fade_in_element(
                backdrop_img,
                (layer_id.clone(), "blur").into(),
                animate,
                gpui::Styled::opacity,
            ))
        });
    let veil_el = fade_in_element(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(scrim_color),
        (layer_id.clone(), "scrim").into(),
        animate,
        move |el, delta| el.bg(scrim_color.opacity(delta)),
    );

    modal_layer_chrome(layer_id, ui)
        .child(blur_slot)
        .child(veil_el)
        .child(modal_center_slot(animated_panel))
        .into_any_element()
}

fn render_modal_header(
    panel_id: &ElementId,
    title: Option<SharedString>,
    custom_header: Option<AnyElement>,
    actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    round_top_left: bool,
    theme: ResolvedTheme,
) -> Option<Div> {
    if title.is_none()
        && custom_header.is_none()
        && actions.is_none()
        && close.is_none()
    {
        return None;
    }
    let r = theme.modal_radius();
    let close_button = close.map(|(label, on_close)| {
        crate::IconButton::new(
            (panel_id.clone(), "close"),
            label,
            crate::icons::x().size(px(16.)),
        )
        .variant(crate::ControlVariant::Ghost)
        .size(crate::ControlSize::Small)
        .render(&theme, move |event, window, cx| {
            on_close(event, window, cx);
        })
    });
    let mut header = div()
        .w_full()
        .h(MODAL_HEADER_HEIGHT)
        .flex_none()
        .px(px(24.))
        .bg(theme.card())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.));
    header = if round_top_left {
        header.rounded_t(r)
    } else {
        header.rounded_tr(r)
    };
    if let Some(custom) = custom_header {
        header = header.child(div().flex_1().min_w_0().child(custom));
    } else if let Some(title) = title {
        header = header.child(
            div()
                .flex_1()
                .min_w_0()
                .font(crate::ui_font())
                .text_size(theme.page_title_size())
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.ink())
                .whitespace_nowrap()
                .truncate()
                .cursor_text()
                .child(crate::selectable::text(
                    (panel_id.clone(), "title"),
                    title,
                )),
        );
    } else {
        header = header.child(div().flex_1().min_w_0());
    }
    if actions.is_some() || close_button.is_some() {
        header = header.child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(actions)
                .children(close_button),
        );
    }
    Some(
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(header)
            .child(crate::h_divider(&theme)),
    )
}

fn render_modal_footer(
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    round_bottom_left: bool,
    theme: ResolvedTheme,
) -> Option<Div> {
    if leading.is_none() && trailing.is_none() {
        return None;
    }
    let r = theme.modal_radius();
    let has_leading = leading.is_some();
    let mut bar = div()
        .w_full()
        .flex_none()
        .px(px(24.))
        .py(px(14.))
        .bg(theme.card())
        .flex()
        .items_center()
        .gap(px(12.));
    bar = if round_bottom_left {
        bar.rounded_b(r)
    } else {
        bar.rounded_br(r)
    };
    bar = if has_leading {
        bar.justify_between()
            .child(div().flex().items_center().gap(px(8.)).children(leading))
            .child(div().flex().items_center().gap(px(8.)).children(trailing))
    } else {
        bar.justify_end().children(trailing)
    };
    Some(
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(crate::h_divider(&theme))
            .child(bar),
    )
}

/// Unified centered modal shell with auto-rounded Header, Body, and Footer slots.
///
/// Renders a `56px` Header slot, built-in `ScrollArea` Body slot
/// (`scrollbar_inset(modal_radius)` + `px(24)`), and optional Footer slot
/// separated by 1px [`crate::h_divider`] rules.
#[must_use]
pub struct ModalShell {
    layer_id: ElementId,
    panel_id: ElementId,
    label: SharedString,
    size: ModalSize,
    max_width: Option<Pixels>,
    height: Option<Pixels>,
    body_max_height: Option<Pixels>,
    title: Option<SharedString>,
    header: Option<AnyElement>,
    header_actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    body: Option<AnyElement>,
    body_padding: Pixels,
    scrollable: bool,
    scroll_a11y_label: Option<SharedString>,
    footer_leading: Option<AnyElement>,
    footer: Option<AnyElement>,
    stacked: bool,
    debug_selector: Option<SharedString>,
}

impl ModalShell {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        let panel_id = id.into();
        let layer_id: ElementId = (panel_id.clone(), "layer").into();
        Self {
            layer_id,
            panel_id,
            label: label.into(),
            size: ModalSize::Medium,
            max_width: None,
            height: None,
            body_max_height: None,
            title: None,
            header: None,
            header_actions: None,
            close: None,
            body: None,
            body_padding: px(24.),
            scrollable: true,
            scroll_a11y_label: None,
            footer_leading: None,
            footer: None,
            stacked: false,
            debug_selector: None,
        }
    }

    pub fn layer_id(mut self, id: impl Into<ElementId>) -> Self {
        self.layer_id = id.into();
        self
    }

    pub const fn size(mut self, size: ModalSize) -> Self {
        self.size = size;
        self
    }

    pub const fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = Some(width);
        self
    }

    pub const fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height);
        self
    }

    pub const fn body_max_height(mut self, height: Pixels) -> Self {
        self.body_max_height = Some(height);
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn header(mut self, content: impl IntoElement) -> Self {
        self.header = Some(content.into_any_element());
        self
    }

    pub fn header_actions(mut self, content: impl IntoElement) -> Self {
        self.header_actions = Some(content.into_any_element());
        self
    }

    pub fn close_button(
        mut self,
        a11y_label: impl Into<SharedString>,
        on_close: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((a11y_label.into(), Box::new(on_close)));
        self
    }

    pub fn body(mut self, content: impl IntoElement) -> Self {
        self.body = Some(content.into_any_element());
        self
    }

    pub const fn body_padding(mut self, padding: Pixels) -> Self {
        self.body_padding = padding;
        self
    }

    pub const fn scrollable(mut self, value: bool) -> Self {
        self.scrollable = value;
        self
    }

    pub fn scroll_a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.scroll_a11y_label = Some(label.into());
        self
    }

    pub fn footer_leading(mut self, content: impl IntoElement) -> Self {
        self.footer_leading = Some(content.into_any_element());
        self
    }

    pub fn footer(mut self, content: impl IntoElement) -> Self {
        self.footer = Some(content.into_any_element());
        self
    }

    /// Marks a secondary modal stacked over another active modal so its
    /// backdrop paints translucent [`ResolvedTheme::scrim`] instead of covering
    /// the lower modal with an opaque workspace blur snapshot.
    pub const fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    /// Attaches a debug selector to the dialog panel for pixel-level layout tests.
    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub fn render(
        self,
        theme: &ResolvedTheme,
        ui: &UiContext,
        cx: &App,
    ) -> AnyElement {
        let r = theme.modal_radius();
        let max_width = self.max_width.unwrap_or_else(|| self.size.max_width());
        let header = render_modal_header(
            &self.panel_id,
            self.title,
            self.header,
            self.header_actions,
            self.close,
            true,
            *theme,
        );
        let footer =
            render_modal_footer(self.footer_leading, self.footer, true, *theme);
        let has_header = header.is_some();
        let has_footer = footer.is_some();

        let body_px = self.body_padding;
        let body_slot: AnyElement = if self.scrollable {
            let mut scroll = crate::scroll_area(
                (self.panel_id.clone(), "body-scroll"),
                theme,
            )
            .scrollbar_inset(r)
            .w_full()
            .min_h_0()
            .viewport_style(move |view| {
                view.px(body_px).py(px(20.)).flex().flex_col()
            })
            .children(self.body);
            if let Some(a11y_label) = self.scroll_a11y_label {
                scroll = scroll.a11y_label(a11y_label);
            }
            if self.height.is_some() {
                scroll = scroll.flex_1();
            } else {
                scroll = scroll
                    .flex_shrink_1()
                    .max_h_viewport(self.body_max_height.unwrap_or(px(680.)));
            }
            div()
                .w_full()
                .min_h_0()
                .when(self.height.is_some(), Styled::flex_1)
                .when(self.height.is_none(), Styled::flex_shrink_1)
                .flex()
                .flex_col()
                .when(!has_header, |d| d.rounded_t(r))
                .when(!has_footer, |d| d.rounded_b(r))
                .overflow_hidden()
                .child(scroll)
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_h_0()
                .when(self.height.is_some(), Styled::flex_1)
                .px(body_px)
                .py(px(20.))
                .when(!has_header, |d| d.rounded_t(r))
                .when(!has_footer, |d| d.rounded_b(r))
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(self.body)
                .into_any_element()
        };

        let mut panel =
            dialog(self.panel_id.clone(), self.label, theme, ui, cx)
                .flex_1()
                .min_w_0()
                .max_w(max_width)
                .when_some(self.height, Styled::h)
                .max_h_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(header)
                .child(body_slot)
                .children(footer);
        if let Some(key) = self.debug_selector {
            panel = panel.debug_selector(move || key.to_string());
        }

        animate_modal_layer(
            self.layer_id,
            self.panel_id,
            panel,
            *theme,
            self.stacked,
            ui,
            cx,
        )
    }
}

impl std::fmt::Debug for ModalShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModalShell")
            .field("layer_id", &self.layer_id)
            .field("panel_id", &self.panel_id)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("max_width", &self.max_width)
            .field("height", &self.height)
            .field("scrollable", &self.scrollable)
            .field("stacked", &self.stacked)
            .finish_non_exhaustive()
    }
}

/// Split-pane centered modal shell for Settings, Skills, and multi-tab dialogs.
///
/// Pairs a fixed `224px` auto-rounded left navigation rail and 1px
/// [`crate::v_divider`] with a stable right content pane so switching tabs
/// never jumps outer shell geometry.
#[must_use]
pub struct SplitModalShell {
    layer_id: ElementId,
    panel_id: ElementId,
    label: SharedString,
    size: ModalSize,
    max_width: Option<Pixels>,
    height: Pixels,
    rail_width: Pixels,
    rail_header: Option<AnyElement>,
    rail_nav: Option<AnyElement>,
    rail_footer: Option<AnyElement>,
    rail_scroll_a11y_label: Option<SharedString>,
    title: Option<SharedString>,
    header: Option<AnyElement>,
    header_actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    body: Option<AnyElement>,
    body_padding: Pixels,
    scrollable: bool,
    body_scroll_a11y_label: Option<SharedString>,
    footer_leading: Option<AnyElement>,
    footer: Option<AnyElement>,
    debug_selector: Option<SharedString>,
    rail_debug_selector: Option<SharedString>,
    pane_debug_selector: Option<SharedString>,
}

impl SplitModalShell {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        let panel_id = id.into();
        let layer_id: ElementId = (panel_id.clone(), "layer").into();
        Self {
            layer_id,
            panel_id,
            label: label.into(),
            size: ModalSize::Large,
            max_width: None,
            height: SPLIT_MODAL_DEFAULT_HEIGHT,
            rail_width: SPLIT_MODAL_RAIL_WIDTH,
            rail_header: None,
            rail_nav: None,
            rail_footer: None,
            rail_scroll_a11y_label: None,
            title: None,
            header: None,
            header_actions: None,
            close: None,
            body: None,
            body_padding: px(24.),
            scrollable: true,
            body_scroll_a11y_label: None,
            footer_leading: None,
            footer: None,
            debug_selector: None,
            rail_debug_selector: None,
            pane_debug_selector: None,
        }
    }

    pub fn layer_id(mut self, id: impl Into<ElementId>) -> Self {
        self.layer_id = id.into();
        self
    }

    pub const fn size(mut self, size: ModalSize) -> Self {
        self.size = size;
        self
    }

    pub const fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = Some(width);
        self
    }

    pub const fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub const fn rail_width(mut self, width: Pixels) -> Self {
        self.rail_width = width;
        self
    }

    pub fn rail_header(mut self, content: impl IntoElement) -> Self {
        self.rail_header = Some(content.into_any_element());
        self
    }

    pub fn rail_nav(mut self, content: impl IntoElement) -> Self {
        self.rail_nav = Some(content.into_any_element());
        self
    }

    pub fn rail_footer(mut self, content: impl IntoElement) -> Self {
        self.rail_footer = Some(content.into_any_element());
        self
    }

    pub fn rail_scroll_a11y_label(
        mut self,
        label: impl Into<SharedString>,
    ) -> Self {
        self.rail_scroll_a11y_label = Some(label.into());
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn header(mut self, content: impl IntoElement) -> Self {
        self.header = Some(content.into_any_element());
        self
    }

    pub fn header_actions(mut self, content: impl IntoElement) -> Self {
        self.header_actions = Some(content.into_any_element());
        self
    }

    pub fn close_button(
        mut self,
        a11y_label: impl Into<SharedString>,
        on_close: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((a11y_label.into(), Box::new(on_close)));
        self
    }

    pub fn body(mut self, content: impl IntoElement) -> Self {
        self.body = Some(content.into_any_element());
        self
    }

    pub const fn body_padding(mut self, padding: Pixels) -> Self {
        self.body_padding = padding;
        self
    }

    pub const fn scrollable(mut self, value: bool) -> Self {
        self.scrollable = value;
        self
    }

    pub fn body_scroll_a11y_label(
        mut self,
        label: impl Into<SharedString>,
    ) -> Self {
        self.body_scroll_a11y_label = Some(label.into());
        self
    }

    pub fn footer_leading(mut self, content: impl IntoElement) -> Self {
        self.footer_leading = Some(content.into_any_element());
        self
    }

    pub fn footer(mut self, content: impl IntoElement) -> Self {
        self.footer = Some(content.into_any_element());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub fn rail_debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.rail_debug_selector = Some(key.into());
        self
    }

    pub fn pane_debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.pane_debug_selector = Some(key.into());
        self
    }

    pub fn render(
        self,
        theme: &ResolvedTheme,
        ui: &UiContext,
        cx: &App,
    ) -> AnyElement {
        let r = theme.modal_radius();
        let max_width = self.max_width.unwrap_or_else(|| self.size.max_width());

        let mut rail_scroll =
            crate::scroll_area((self.panel_id.clone(), "rail-scroll"), theme)
                .scrollbar_inset(r)
                .flex_1()
                .min_h_0()
                .w_full()
                .viewport_style(|view| {
                    view.px(px(8.)).py(px(8.)).flex().flex_col()
                })
                .children(self.rail_nav);
        if let Some(a11y_label) = self.rail_scroll_a11y_label {
            rail_scroll = rail_scroll.a11y_label(a11y_label);
        }

        let mut rail = div()
            .w(self.rail_width)
            .flex_none()
            .h_full()
            .rounded_l(r)
            .bg(theme.dock())
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(self.rail_header)
            .child(rail_scroll)
            .children(self.rail_footer);
        if let Some(key) = self.rail_debug_selector {
            rail = rail.debug_selector(move || key.to_string());
        }

        let header = render_modal_header(
            &self.panel_id,
            self.title,
            self.header,
            self.header_actions,
            self.close,
            false,
            *theme,
        );
        let footer = render_modal_footer(
            self.footer_leading,
            self.footer,
            false,
            *theme,
        );
        let has_header = header.is_some();
        let has_footer = footer.is_some();
        let body_px = self.body_padding;
        let body_slot: AnyElement = if self.scrollable {
            let mut body_scroll = crate::scroll_area(
                (self.panel_id.clone(), "body-scroll"),
                theme,
            )
            .scrollbar_inset(r)
            .flex_1()
            .min_h_0()
            .w_full()
            .viewport_style(move |view| {
                view.px(body_px).py(px(20.)).flex().flex_col()
            })
            .children(self.body);
            if let Some(a11y_label) = self.body_scroll_a11y_label {
                body_scroll = body_scroll.a11y_label(a11y_label);
            }
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .when(!has_header, |d| d.rounded_tr(r))
                .when(!has_footer, |d| d.rounded_br(r))
                .overflow_hidden()
                .child(body_scroll)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(body_px)
                .py(px(20.))
                .when(!has_header, |d| d.rounded_tr(r))
                .when(!has_footer, |d| d.rounded_br(r))
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(self.body)
                .into_any_element()
        };

        let mut right_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_r(r)
            .bg(theme.card())
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(header)
            .child(body_slot)
            .children(footer);
        if let Some(key) = self.pane_debug_selector {
            right_pane = right_pane.debug_selector(move || key.to_string());
        }

        let mut panel =
            dialog(self.panel_id.clone(), self.label, theme, ui, cx)
                .flex_1()
                .min_w_0()
                .max_w(max_width)
                .h(self.height)
                .max_h_full()
                .overflow_hidden()
                .flex()
                .flex_row()
                .child(rail)
                .child(crate::v_divider(theme))
                .child(right_pane);
        if let Some(key) = self.debug_selector {
            panel = panel.debug_selector(move || key.to_string());
        }

        animate_modal_layer(
            self.layer_id,
            self.panel_id,
            panel,
            *theme,
            false,
            ui,
            cx,
        )
    }
}

impl std::fmt::Debug for SplitModalShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SplitModalShell")
            .field("layer_id", &self.layer_id)
            .field("panel_id", &self.panel_id)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("max_width", &self.max_width)
            .field("height", &self.height)
            .field("rail_width", &self.rail_width)
            .field("scrollable", &self.scrollable)
            .finish_non_exhaustive()
    }
}

/// Replacement for the retired `InteractiveElement::on_prepaint` hook.
///
/// `gpui-pre` gives interactive elements no prepaint callback, but popover
/// placement needs the trigger's laid-out bounds. This wrapper forwards every
/// interactive trait to the element it wraps and reports the same `bounds`
/// that `Element::prepaint` receives, which is exactly what the old hook
/// delivered. Delegation keeps the wrapped element's styles, focus tracking,
/// hitboxes and accessibility node unchanged.
/// Callback run after the wrapped element prepaints, receiving its real bounds.
type PrepaintListener = Box<dyn Fn(Bounds<Pixels>, &mut App) + 'static>;

#[must_use]
pub struct PrepaintBounds<E> {
    element: E,
    listener: PrepaintListener,
}

impl<E> PrepaintBounds<E> {
    pub fn new(
        element: E,
        listener: impl Fn(Bounds<Pixels>, &mut App) + 'static,
    ) -> Self {
        Self {
            element,
            listener: Box::new(listener),
        }
    }
}

impl<E> std::fmt::Debug for PrepaintBounds<E> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintBounds").finish_non_exhaustive()
    }
}

impl<E: Styled> Styled for PrepaintBounds<E> {
    fn style(&mut self) -> &mut gpui::StyleRefinement {
        self.element.style()
    }
}

impl<E: gpui::InteractiveElement> gpui::InteractiveElement
    for PrepaintBounds<E>
{
    fn interactivity(&mut self) -> &mut gpui::Interactivity {
        self.element.interactivity()
    }
}

impl<E: gpui::InteractiveElement> gpui::StatefulInteractiveElement
    for PrepaintBounds<E>
{
}

impl<E: ParentElement> ParentElement for PrepaintBounds<E> {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.element.extend(elements);
    }
}

impl<E: gpui::Element> gpui::Element for PrepaintBounds<E> {
    type RequestLayoutState = E::RequestLayoutState;
    type PrepaintState = E::PrepaintState;

    fn id(&self) -> Option<ElementId> {
        self.element.id()
    }

    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        self.element.source_location()
    }

    fn a11y_role(&self) -> Option<Role> {
        self.element.a11y_role()
    }

    fn write_a11y_info(&self, node: &mut accesskit::Node) {
        self.element.write_a11y_info(node);
    }

    fn a11y_synthetic_children(
        &mut self,
        state: &mut Self::PrepaintState,
        builder: &mut gpui::A11ySubtreeBuilder<'_>,
    ) {
        self.element.a11y_synthetic_children(state, builder);
    }

    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        self.element.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let prepaint = self
            .element
            .prepaint(id, inspector, bounds, state, window, cx);
        // Run after the wrapped element prepainted, like the old hook, so it
        // observes the same frame's bounds and hitbox work.
        (self.listener)(bounds, cx);
        prepaint
    }

    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.element
            .paint(id, inspector, bounds, layout, prepaint, window, cx);
    }
}

/// Records the trigger's actual bounds after layout, including scrolling.
pub fn anchor_trigger<E>(
    element: E,
    anchor_id: impl Into<SharedString>,
    ui: &UiContext,
) -> PrepaintBounds<E>
where
    E: gpui::StatefulInteractiveElement + gpui::Element,
{
    let id = anchor_id.into();
    let host = ui.overlays.downgrade();
    PrepaintBounds::new(element, move |bounds, cx| {
        let _ = host.update(cx, |host, cx| {
            host.measure_anchor(id.clone(), bounds, cx);
        });
    })
}

/// Draws in the deferred overlay layer, anchored to a measured trigger.
/// Focus-taking callers synchronize `set_popup`; hover cards do not.
pub fn popover(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: false },
        true,
    )
}

/// Positions a hover card without taking the pointer. A tooltip must not
/// occlude its trigger, or the click that the card is describing never lands.
pub fn information_popover(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: false },
        false,
    )
}

pub fn popover_above(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Vertical { rtl, above: true },
        true,
    )
}

/// Draws in the deferred overlay layer beside a measured trigger.
///
/// Opens to the right in LTR (left in RTL) by `gap` and bottom-aligns with the
/// trigger's bottom edge, capping outer height to the viewport without
/// attaching a redundant outer scroll container (so inner [`crate::scroll_area`]
/// owns scrolling and UIA `ScrollPattern`).
#[expect(
    clippy::too_many_arguments,
    reason = "matches popover/popover_above signature plus explicit horizontal gap"
)]
pub fn popover_beside(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    gap: Pixels,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    rtl: bool,
) -> AnyElement {
    popover_with_placement(
        id,
        anchor_id,
        content,
        ui,
        window,
        cx,
        PopoverPlacement::Beside { rtl, gap },
        true,
    )
}

enum PopoverPlacement {
    Vertical { rtl: bool, above: bool },
    Beside { rtl: bool, gap: Pixels },
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared popover overlay shell across vertical and beside placements"
)]
fn popover_with_placement(
    id: impl Into<SharedString>,
    anchor_id: impl Into<SharedString>,
    content: impl IntoElement,
    ui: &UiContext,
    window: &Window,
    cx: &App,
    placement: PopoverPlacement,
    capture_pointer: bool,
) -> AnyElement {
    let id = id.into();
    let anchor_id = anchor_id.into();
    let host = ui.overlays.read(cx);
    let Some(bounds) = host.anchor_bounds(anchor_id.as_ref()) else {
        // The trigger was never measured, or it stopped being prepainted: keep
        // the empty shell and let this frame's prepaint confirm the anchor is
        // gone instead of leaving the overlay scope open forever.
        let host = ui.overlays.downgrade();
        let scope = id.clone();
        return PrepaintBounds::new(div().id(id), move |_, cx| {
            let _ = host.update(cx, |host, cx| {
                host.validate_anchor(scope.clone(), anchor_id.as_ref(), cx);
            });
        })
        .into_any_element();
    };
    let focus = host
        .popup
        .as_ref()
        .filter(|scope| scope.id == id)
        .map(|scope| scope.root.clone());
    let viewport_h: f32 = window.viewport_size().height.into();
    let (position, anchor, offset, max_h, outer_scroll, spring_xy) =
        match placement {
            PopoverPlacement::Vertical { rtl, above } => {
                let bounds_top: f32 = bounds.top().into();
                let bounds_bottom: f32 = bounds.bottom().into();
                let (effective_above, avail_h) = resolve_popover_vertical(
                    bounds_top,
                    bounds_bottom,
                    viewport_h,
                    above,
                );
                let position = if effective_above {
                    if rtl {
                        point(bounds.right(), bounds.top())
                    } else {
                        point(bounds.left(), bounds.top())
                    }
                } else if rtl {
                    point(bounds.right(), bounds.bottom())
                } else {
                    point(bounds.left(), bounds.bottom())
                };
                let anchor = if effective_above && rtl {
                    Anchor::BottomRight
                } else if effective_above {
                    Anchor::BottomLeft
                } else if rtl {
                    Anchor::TopRight
                } else {
                    Anchor::TopLeft
                };
                let offset = point(
                    px(0.),
                    if effective_above { px(-8.) } else { px(4.) },
                );
                let offset_y = if effective_above { 8.0_f32 } else { -8.0_f32 };
                (position, anchor, offset, avail_h, true, (0.0_f32, offset_y))
            }
            PopoverPlacement::Beside { rtl, gap } => {
                let position = if rtl {
                    point(bounds.left(), bounds.bottom())
                } else {
                    point(bounds.right(), bounds.bottom())
                };
                let anchor = if rtl {
                    Anchor::BottomRight
                } else {
                    Anchor::BottomLeft
                };
                let offset = point(if rtl { -gap } else { gap }, px(0.));
                let max_h = (viewport_h - 16.0).max(200.0);
                let offset_x = if rtl { 6.0_f32 } else { -6.0_f32 };
                (position, anchor, offset, max_h, false, (offset_x, 0.0_f32))
            }
        };
    let weak = ui.overlays.downgrade();
    let outside_scope = capture_pointer.then(|| id.clone());
    let validate_scope = id.clone();
    let spring_id = SharedString::from(format!("{id}-spring"));
    let mut panel = div()
        .id(id)
        .key_context("FlowyPopover")
        .when_some(focus, |panel, focus| {
            panel.track_focus(&focus).tab_stop(true)
        });
    if let Some(outside_scope) = outside_scope {
        let outside_host = ui.overlays.downgrade();
        panel = panel.occlude().max_h(px(max_h));
        if outer_scroll {
            panel = panel.overflow_y_scroll();
        }
        panel = panel.on_mouse_down_out(move |event, _, cx| {
            // Let the trigger perform its normal toggle rather than closing
            // on mouse-down and reopening on its following click.
            if bounds.contains(&event.position) {
                return;
            }
            let _ = outside_host.update(cx, |_, cx| {
                cx.emit(OverlayEvent::CloseRequested {
                    scope: outside_scope.clone(),
                    reason: CloseReason::Outside,
                });
            });
            cx.stop_propagation();
        });
    }
    let panel = panel.child(content);
    let panel = PrepaintBounds::new(panel, move |_, cx| {
        let _ = weak.update(cx, |host, cx| {
            host.validate_anchor(
                validate_scope.clone(),
                anchor_id.as_ref(),
                cx,
            );
        });
    });
    let panel =
        if crate::motion::travel_scale(ui.snapshot(cx).motion_policy()) > 0.0 {
            if capture_pointer {
                let (offset_x, offset_y) = spring_xy;
                gpui::AnimationExt::with_spring(
                    panel,
                    spring_id,
                    gpui::SpringAnimation::new(crate::motion::spring_snappy())
                        .to(1.0_f32)
                        .from(0.0_f32),
                    move |el, phase| {
                        let el = el.opacity(phase.clamp(0.0, 1.0)).relative();
                        let remain = 1.0 - phase;
                        if offset_x == 0.0 {
                            el.top(px(offset_y * remain))
                        } else {
                            el.left(px(offset_x * remain))
                        }
                    },
                )
                .into_any_element()
            } else {
                // Hover tooltips / information popovers stay crisp and
                // immediate: subtle opacity fade with zero spatial bounce.
                gpui::AnimationExt::with_animation(
                    panel,
                    spring_id,
                    gpui::Animation::new(crate::motion::FAST_FADE)
                        .with_easing(crate::motion::entrance()),
                    |el, delta| el.opacity(delta.clamp(0.0, 1.0)),
                )
                .into_any_element()
            }
        } else {
            panel.into_any_element()
        };
    deferred(
        anchored()
            .anchor(anchor)
            .position(position)
            .offset(offset)
            .snap_to_window_with_margin(px(8.))
            .child(panel),
    )
    .into_any_element()
}

/// Choose the vertical side for an anchored popover and clamp its max height
/// to the available space on that side so `snap_to_window_with_margin` never
/// pushes a tall popover back on top of its trigger button.
fn resolve_popover_vertical(
    bounds_top: f32,
    bounds_bottom: f32,
    viewport_h: f32,
    prefer_above: bool,
) -> (bool, f32) {
    const MARGIN: f32 = 8.0;
    const GAP_ABOVE: f32 = 8.0;
    const GAP_BELOW: f32 = 4.0;
    let space_above = (bounds_top - MARGIN - GAP_ABOVE).max(0.0);
    let space_below =
        (viewport_h - bounds_bottom - MARGIN - GAP_BELOW).max(0.0);
    let effective_above = if prefer_above {
        !(space_above < 420.0 && space_below > space_above)
    } else {
        space_below < 320.0 && space_above > space_below
    };
    let avail = if effective_above {
        space_above
    } else {
        space_below
    };
    let max_h = avail.min((viewport_h - 32.0).max(48.0)).max(48.0);
    (effective_above, max_h)
}

pub fn menu(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Stateful<Div> {
    let root = ui.overlays.read(cx).popup_focus();
    div()
        .id(id)
        .role(Role::Menu)
        .aria_label(label)
        .bg(theme.card())
        .text_color(theme.ink())
        .font(crate::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .border_1()
        .border_color(theme.modal_border())
        .rounded(theme.radius_card())
        .shadow(popover_shadow(*theme))
        .p_1()
        .gap(px(2.))
        .flex()
        .flex_col()
        .on_key_down(move |event: &KeyDownEvent, window, cx| {
            let Some(root) = root.as_ref() else {
                return;
            };
            match event.keystroke.key.as_str() {
                "down" | "up" => {
                    cycle_within(root, event.keystroke.key == "up", window, cx);
                    cx.stop_propagation();
                }
                "home" | "end" => {
                    root.focus(window, cx);
                    cycle_within(
                        root,
                        event.keystroke.key == "end",
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }
                _ => {}
            }
        })
}

pub fn menu_item(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    disabled: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let label = label.into();
    // `button` only stores the label as the accessible name; menu rows must
    // also render it, otherwise a popover shows blank rows with just hover and
    // selection affordances. Colors come from the resolved theme so the row
    // stays readable in both light and dark mode.
    crate::button(id, label.clone(), disabled, theme, on_click)
        .role(Role::MenuItem)
        .text_color(if disabled { theme.muted() } else { theme.ink() })
        .child(label)
        .test_support()
}

pub fn menu_item_with_icon(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    disabled: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let id = id.into();
    let icon_id: ElementId = (id.clone(), "icon").into();
    let label = label.into();
    crate::button(id, label.clone(), disabled, theme, on_click)
        .role(Role::MenuItem)
        .text_color(if disabled { theme.muted() } else { theme.ink() })
        .child(div().id(icon_id).child(icon))
        .child(label)
        .test_support()
}

pub fn tooltip(
    id: impl Into<gpui::ElementId>,
    text: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    div()
        .id(id)
        .role(Role::Tooltip)
        .bg(theme.card())
        .text_color(theme.ink())
        .font(crate::ui_font())
        .text_size(theme.caption_size())
        .line_height(theme.caption_size() * 1.5)
        .border_1()
        .border_color(theme.modal_border())
        .rounded(theme.radius_control())
        .shadow(popover_shadow(*theme))
        .px_2()
        .py_1()
        .child(text.into())
        // The only `Role::Tooltip` element in the tree; UI tests find it with
        // `find_all_by_role` instead of the removed accessibility tree.
        .test_support()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{
        KeyUpEvent, Keystroke, Modifiers, Render, TestAppContext,
        VisualTestContext,
    };

    struct Harness {
        host: Entity<OverlayHost>,
        background: FocusHandle,
        first: FocusHandle,
        second: FocusHandle,
        open: bool,
        popup: bool,
        _host_sub: Subscription,
    }

    impl Harness {
        fn new(cx: &mut Context<'_, Self>) -> Self {
            let host = cx.new(OverlayHost::new);
            OverlayHost::install(&host, cx);
            let host_sub = cx.observe(&host, |_, _, cx| cx.notify());
            Self {
                host,
                background: cx.focus_handle().tab_stop(true),
                first: cx.focus_handle().tab_stop(true),
                second: cx.focus_handle().tab_stop(true),
                open: true,
                popup: false,
                _host_sub: host_sub,
            }
        }
    }

    impl Render for Harness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            self.host.update(cx, |host, cx| {
                host.begin_frame(window);
                host.set_fallback_focus(&self.background);
                host.set_modal(self.open.then(|| "dialog".into()), window, cx);
                host.set_popup(self.popup.then(|| "menu".into()), window, cx);
            });
            let modal_focus = self.host.read(cx).modal_focus();
            let mut root = div().id("root").size_full().child(
                div()
                    .id("background")
                    .track_focus(&self.background)
                    .tab_stop(true)
                    .child("Background"),
            );
            if let Some(modal_focus) = modal_focus {
                root = root.child(
                    div()
                        .id("modal")
                        .role(Role::Dialog)
                        .track_focus(&modal_focus)
                        .tab_stop(true)
                        .child(
                            div()
                                .id("first")
                                .track_focus(&self.first)
                                .tab_stop(true)
                                .child("First"),
                        )
                        .child(
                            div()
                                .id("second")
                                .track_focus(&self.second)
                                .tab_stop(true)
                                .child("Second"),
                        ),
                );
            }
            if let Some(popup_focus) = self.host.read(cx).popup_focus() {
                root = root.child(
                    div()
                        .id("popup")
                        .role(Role::Menu)
                        .track_focus(&popup_focus)
                        .tab_stop(true)
                        .child("Menu"),
                );
            }
            root
        }
    }

    fn press(cx: &mut VisualTestContext, key: &'static str) {
        let keystroke = Keystroke::parse(key).unwrap();
        cx.simulate_event(KeyDownEvent {
            keystroke: keystroke.clone(),
            is_held: false,
            prefer_character_input: false,
        });
        cx.simulate_event(KeyUpEvent { keystroke });
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.update(Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn modal_tabs_wrap_and_skip_background(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Harness::new(cx));
        draw(cx);
        let first = cx.read_entity(&view, |view, _| view.first.clone());
        let second = cx.read_entity(&view, |view, _| view.second.clone());
        cx.update(|window, cx| first.focus(window, cx));
        press(cx, "tab");
        assert!(cx.update(|window, _| second.is_focused(window)));
        press(cx, "tab");
        assert!(cx.update(|window, _| first.is_focused(window)));
        press(cx, "shift-tab");
        assert!(cx.update(|window, _| second.is_focused(window)));
    }

    #[gpui::test]
    fn escape_requests_close_without_changing_business_scope(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Harness::new(cx));
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let capture = events.clone();
        let subscription = cx.update(|_, cx| {
            let host = view.read(cx).host.clone();
            cx.subscribe(&host, move |_, event: &OverlayEvent, _| {
                capture.borrow_mut().push(event.clone());
            })
        });
        draw(cx);
        press(cx, "escape");
        assert_eq!(
            events.borrow().as_slice(),
            &[OverlayEvent::CloseRequested {
                scope: "dialog".into(),
                reason: CloseReason::Escape
            }]
        );
        assert!(
            cx.read_entity(&view, |view, cx| view.host.read(cx).modal_active())
        );
        drop(subscription);
    }

    #[gpui::test]
    fn nested_popup_closes_before_dialog_and_restores_its_trigger(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Harness::new(cx));
        draw(cx);
        let first = cx.read_entity(&view, |view, _| view.first.clone());
        cx.update(|window, cx| first.focus(window, cx));
        view.update(cx, |view, cx| {
            view.popup = true;
            cx.notify();
        });
        draw(cx);
        assert_eq!(
            cx.read_entity(&view, |view, cx| view.host.read(cx).active_scope()),
            Some("menu".into())
        );
        view.update(cx, |view, cx| {
            view.popup = false;
            cx.notify();
        });
        draw(cx);
        assert!(cx.update(|window, _| first.is_focused(window)));
        assert_eq!(
            cx.read_entity(&view, |view, cx| view.host.read(cx).active_scope()),
            Some("dialog".into())
        );
    }

    struct LayerHarness {
        ui: UiContext,
    }

    impl Render for LayerHarness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            self.ui.overlays.update(cx, |host, cx| {
                host.begin_frame(window);
                host.set_modal(Some("layer".into()), window, cx);
            });
            let theme = self.ui.snapshot(cx);
            modal_layer(
                "layer-root",
                &theme,
                &self.ui,
                dialog("layer-dialog", "Layer dialog", &theme, &self.ui, cx)
                    .w(px(240.))
                    .h(px(160.))
                    .child("Dialog"),
            )
        }
    }

    #[gpui::test]
    fn modal_layer_closes_only_outside_the_dialog(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| LayerHarness {
            ui: UiContext::new(crate::ThemeOptions::default(), false, cx),
        });
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let capture = events.clone();
        let subscription = cx.update(|_, cx| {
            let host = view.read(cx).ui.overlays.clone();
            cx.subscribe(&host, move |_, event: &OverlayEvent, _| {
                capture.borrow_mut().push(event.clone());
            })
        });
        draw(cx);
        let size = cx.update(|window, _| window.viewport_size());
        cx.simulate_click(
            point(size.width / 2., size.height / 2.),
            Modifiers::none(),
        );
        assert!(events.borrow().is_empty());
        cx.simulate_click(point(px(1.), px(1.)), Modifiers::none());
        assert_eq!(
            events.borrow().as_slice(),
            &[OverlayEvent::CloseRequested {
                scope: "layer".into(),
                reason: CloseReason::Outside,
            }]
        );
        drop(subscription);
    }

    #[gpui::test]
    fn confirmed_close_restores_fallback_when_trigger_is_gone(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| Harness::new(cx));
        draw(cx);
        let background =
            cx.read_entity(&view, |view, _| view.background.clone());
        view.update(cx, |view, cx| {
            view.open = false;
            cx.notify();
        });
        draw(cx);
        assert!(cx.update(|window, _| background.is_focused(window)));
    }

    #[gpui::test]
    fn point_anchor_survives_frames_until_popup_closes(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, cx| Harness::new(cx));
        let host = cx.new(OverlayHost::new);
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let capture = events.clone();
        let subscription = cx.update(|_, cx| {
            cx.subscribe(&host, move |_, event: &OverlayEvent, _| {
                capture.borrow_mut().push(event.clone());
            })
        });
        let anchor_id: SharedString = "context-point".into();
        let scope: SharedString = "context-menu".into();
        cx.update(|window, cx| {
            host.update(cx, |host, cx| {
                host.set_point_anchor(
                    anchor_id.clone(),
                    point(px(140.), px(220.)),
                    cx,
                );
                host.set_popup(Some(scope.clone()), window, cx);
                // Advance two frames without re-measuring the anchor; sticky
                // point anchors must stay valid and not emit AnchorRemoved.
                host.begin_frame(window);
                host.begin_frame(window);
                host.validate_anchor(scope.clone(), &anchor_id, cx);
            });
        });
        assert!(events.borrow().is_empty());
        assert_eq!(
            host.read_with(cx, |host, _| host.anchor_bounds(&anchor_id)),
            Some(Bounds {
                origin: point(px(140.), px(220.)),
                size: size(px(1.), px(1.)),
            })
        );
        // Closing the popup must purge sticky point anchors so stale entries
        // cannot accumulate across opens.
        cx.update(|window, cx| {
            host.update(cx, |host, cx| host.set_popup(None, window, cx));
        });
        assert!(
            host.read_with(cx, |host, _| host.anchor_bounds(&anchor_id))
                .is_none()
        );
        // Repeated set_point_anchor replaces prior sticky anchors, and
        // transitioning directly to a modal purges them cleanly too.
        let second_anchor: SharedString = "context-point-2".into();
        cx.update(|window, cx| {
            host.update(cx, |host, cx| {
                host.set_point_anchor(
                    anchor_id.clone(),
                    point(px(10.), px(20.)),
                    cx,
                );
                host.set_point_anchor(
                    second_anchor.clone(),
                    point(px(30.), px(40.)),
                    cx,
                );
                assert!(host.anchor_bounds(&anchor_id).is_none());
                assert!(host.anchor_bounds(&second_anchor).is_some());
                host.set_popup(Some(scope.clone()), window, cx);
                host.set_modal(Some("rename-dialog".into()), window, cx);
                assert!(host.anchor_bounds(&second_anchor).is_none());
            });
        });
        drop(subscription);
    }

    #[test]
    fn popover_vertical_flips_when_upper_space_is_tight_and_never_exceeds_side()
    {
        // Home composer `+` button sits near vertical center (~380px top,
        // ~412px bottom on an 820px viewport): prefer_above must flip below
        // where there is more room and clamp max_h strictly within space_below.
        let (above, max_h) =
            resolve_popover_vertical(380.0, 412.0, 820.0, true);
        assert!(!above);
        assert!(max_h <= 820.0 - 412.0 - 12.0);

        // Chat composer at bottom (~750px top, ~782px bottom): stays above and
        // clamps strictly within space_above so it never overlaps the trigger.
        let (above, max_h) =
            resolve_popover_vertical(750.0, 782.0, 820.0, true);
        assert!(above);
        assert!(max_h <= 750.0 - 12.0);

        // Downward popover near bottom flips above when more room exists above.
        let (above, max_h) =
            resolve_popover_vertical(700.0, 732.0, 820.0, false);
        assert!(above);
        assert!(max_h <= 700.0 - 12.0);
    }

    #[gpui::test]
    fn modal_restore_focus_supports_explicit_single_source_override(
        cx: &mut TestAppContext,
    ) {
        struct RestoreHarness {
            host: Entity<OverlayHost>,
            background: FocusHandle,
            explicit_target: FocusHandle,
        }

        impl Render for RestoreHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let modal_focus = self.host.read(cx).modal_focus();
                div()
                    .id("restore-root")
                    .size_full()
                    .child(
                        div()
                            .id("restore-bg")
                            .track_focus(&self.background)
                            .tab_stop(true)
                            .child("Background"),
                    )
                    .child(
                        div()
                            .id("restore-target")
                            .track_focus(&self.explicit_target)
                            .tab_stop(true)
                            .child("Target"),
                    )
                    .when_some(modal_focus, |root, focus| {
                        root.child(
                            div()
                                .id("restore-modal")
                                .role(Role::Dialog)
                                .track_focus(&focus)
                                .tab_stop(true)
                                .child("Modal"),
                        )
                    })
            }
        }

        let (view, cx) = cx.add_window_view(|_, cx| RestoreHarness {
            host: cx.new(OverlayHost::new),
            background: cx.focus_handle().tab_stop(true),
            explicit_target: cx.focus_handle().tab_stop(true),
        });
        let (host, background, explicit_target) =
            cx.read_entity(&view, |view, _| {
                (
                    view.host.clone(),
                    view.background.clone(),
                    view.explicit_target.clone(),
                )
            });
        draw(cx);

        // 1) Explicit restore handle passed when opening overrides `window.focused(cx)`.
        cx.update(|window, cx| {
            background.focus(window, cx);
            host.update(cx, |host, cx| {
                host.set_modal_with_restore(
                    Some("preview".into()),
                    Some(&explicit_target),
                    window,
                    cx,
                );
            });
        });
        draw(cx);
        cx.update(|window, cx| {
            host.update(cx, |host, cx| host.set_modal(None, window, cx));
        });
        draw(cx);
        assert!(
            cx.update(|window, _| explicit_target.is_focused(window)),
            "set_modal_with_restore on open must restore the explicit target"
        );

        // 2) `set_modal_restore_focus` updates the active modal's restore target cleanly.
        cx.update(|window, cx| {
            background.focus(window, cx);
            host.update(cx, |host, cx| {
                host.set_modal(Some("preview".into()), window, cx);
                host.set_modal_restore_focus(&explicit_target);
            });
        });
        draw(cx);
        cx.update(|window, cx| {
            host.update(cx, |host, cx| host.set_modal(None, window, cx));
        });
        draw(cx);
        assert!(
            cx.update(|window, _| explicit_target.is_focused(window)),
            "set_modal_restore_focus must restore the explicit target on close"
        );

        // 3) Explicit restore handle passed on close overrides captured open focus.
        cx.update(|window, cx| {
            background.focus(window, cx);
            host.update(cx, |host, cx| {
                host.set_modal(Some("preview".into()), window, cx);
            });
        });
        draw(cx);
        cx.update(|window, cx| {
            host.update(cx, |host, cx| {
                host.set_modal_with_restore(
                    None,
                    Some(&explicit_target),
                    window,
                    cx,
                );
            });
        });
        draw(cx);
        assert!(
            cx.update(|window, _| explicit_target.is_focused(window)),
            "set_modal_with_restore on close must restore the explicit target"
        );
    }

    #[gpui::test]
    fn modal_backdrop_cache_lifecycle_in_overlay_host(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| LayerHarness {
            ui: UiContext::new(crate::ThemeOptions::default(), true, cx),
        });
        let overlays =
            cx.read_entity(&view, |view, _| view.ui.overlays.clone());
        let theme = cx.read_entity(&view, |view, _| view.ui.theme.clone());

        // Popup -> modal on headless TestWindow degrades cleanly without
        // lingering in `pending_clean_capture`.
        cx.update(|window, cx| {
            overlays.update(cx, |host, cx| {
                host.set_modal(None, window, cx);
                host.set_popup(Some("user-menu".into()), window, cx);
                host.set_modal(Some("settings".into()), window, cx);
                assert!(!host.modal_backdrop_pending());
                assert!(host.modal_backdrop(true).is_none());
            });
        });

        // Injecting a synthetic blurred snapshot exposes it only for the
        // matching theme polarity, drops it when closing, and invalidates it on
        // live theme switch.
        cx.update(|window, cx| {
            let img = crate::backdrop_blur::build_render_image(
                16,
                16,
                vec![28u8; 16 * 16 * 4],
            )
            .expect("synthetic blur image");
            let size = crate::backdrop_blur::ClientPixelSize {
                width: 1280,
                height: 820,
            };
            overlays.update(cx, |host, cx| {
                host.backdrop.store(img, size, true, window, cx);
                assert!(host.modal_backdrop(true).is_some());
                assert!(host.modal_backdrop(false).is_none());
            });
            // Live theme switch Dark -> Light invalidates stale dark snapshot.
            theme.update(cx, |state, cx| {
                state.update(crate::ThemeOptions::default(), false, cx);
            });
            overlays.update(cx, |host, cx| {
                host.set_modal(Some("settings".into()), window, cx);
                assert!(host.modal_backdrop(true).is_none());
                assert!(host.modal_backdrop(false).is_none());
            });

            // Re-store and verify closing the modal drops the snapshot.
            let img2 = crate::backdrop_blur::build_render_image(
                16,
                16,
                vec![240u8; 16 * 16 * 4],
            )
            .expect("synthetic light blur image");
            overlays.update(cx, |host, cx| {
                host.backdrop.store(img2, size, false, window, cx);
                assert!(host.modal_backdrop(false).is_some());
                host.set_modal(None, window, cx);
                assert!(host.modal_backdrop(false).is_none());
            });
        });
    }

    #[gpui::test]
    fn backdrop_generation_guards_stale_callbacks_and_blocks_popups_and_drawers(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| LayerHarness {
            ui: UiContext::new(crate::ThemeOptions::default(), true, cx),
        });
        let overlays =
            cx.read_entity(&view, |view, _| view.ui.overlays.clone());

        cx.update(|window, cx| {
            let img = crate::backdrop_blur::build_render_image(
                16,
                16,
                vec![28u8; 16 * 16 * 4],
            )
            .expect("synthetic blur image");
            let size = crate::backdrop_blur::ClientPixelSize {
                width: 1280,
                height: 820,
            };
            overlays.update(cx, |host, cx| {
                // 1) Stale generation token must no-op when completed out of order.
                host.backdrop
                    .store(Arc::clone(&img), size, true, window, cx);
                let stale_gen = host.backdrop.begin_pending_capture(window, cx);
                assert!(host.modal_backdrop_pending());
                assert!(host.modal_backdrop(true).is_none());

                // 2) `set_popup(Some(...))` must not sneak a popup in during pending capture.
                host.set_popup(Some("late-menu".into()), window, cx);
                assert!(host.popup_focus().is_none());

                // 3) Superseding via close/reopen invalidates `stale_gen`.
                host.set_modal(None, window, cx);
                assert!(!host.modal_backdrop_pending());
                host.set_modal(Some("settings".into()), window, cx);
                let fresh_gen = host.backdrop.begin_pending_capture(window, cx);
                assert_ne!(stale_gen, fresh_gen);
                host.complete_pending_backdrop_capture(stale_gen, window, cx);
                assert!(host.modal_backdrop_pending());

                // 4) `capture_backdrop = false` clears prior cache and skips capture.
                host.backdrop.store(img, size, true, window, cx);
                assert!(host.modal_backdrop(true).is_some());
                host.set_modal_with_options(
                    Some("board-inspector-drawer".into()),
                    None,
                    false,
                    window,
                    cx,
                );
                assert!(host.modal_active());
                assert!(host.modal_backdrop(true).is_none());
                assert!(!host.modal_backdrop_pending());
            });
        });
    }

    struct StackedShellHarness {
        ui: UiContext,
    }

    impl Render for StackedShellHarness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            self.ui.overlays.update(cx, |host, _| {
                host.begin_frame(window);
            });
            let theme = self.ui.snapshot(cx);
            div().size_full().relative().child(
                ModalShell::new("stacked-modal", "Stacked modal")
                    .stacked(true)
                    .title("Unlock")
                    .body(div().child("Secondary confirmation"))
                    .render(&theme, &self.ui, cx),
            )
        }
    }

    #[gpui::test]
    fn stacked_modal_skips_cached_blur_image_and_renders_scrim_only(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, cx| StackedShellHarness {
            ui: UiContext::new(crate::ThemeOptions::default(), true, cx),
        });
        let overlays =
            cx.read_entity(&view, |view, _| view.ui.overlays.clone());
        let theme = cx.read_entity(&view, |view, cx| view.ui.snapshot(cx));
        cx.update(|window, cx| {
            let img = crate::backdrop_blur::build_render_image(
                16,
                16,
                vec![28u8; 16 * 16 * 4],
            )
            .expect("synthetic blur image");
            let size = crate::backdrop_blur::ClientPixelSize {
                width: 1280,
                height: 820,
            };
            overlays.update(cx, |host, cx| {
                host.set_modal(Some("lower-modal".into()), window, cx);
                host.backdrop.store(img, size, true, window, cx);
                assert!(host.modal_backdrop(true).is_some());

                let (primary_img, primary_pending, primary_scrim) =
                    resolved_modal_backdrop(host, theme, false);
                assert!(primary_img.is_some());
                assert!(!primary_pending);
                assert_eq!(primary_scrim, theme.scrim_over_blur());

                let (stacked_img, stacked_pending, stacked_scrim) =
                    resolved_modal_backdrop(host, theme, true);
                assert!(stacked_img.is_none());
                assert!(!stacked_pending);
                assert_eq!(stacked_scrim, theme.scrim());
            });
        });
        // Drawing the stacked shell must succeed cleanly while `OverlayHost` still
        // retains the lower modal's cached backdrop without covering it.
        draw(cx);
        cx.read_entity(&view, |view, cx| {
            let host = view.ui.overlays.read(cx);
            assert!(host.modal_backdrop(true).is_some());
            assert!(!host.modal_backdrop_pending());
        });
    }
}
