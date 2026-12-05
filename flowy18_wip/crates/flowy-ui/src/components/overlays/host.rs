//! Window-scoped `OverlayHost` focus lifetime, scrim backdrop cache, and
//! measured popover anchor registry.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::{
    App, Bounds, Context, Entity, EventEmitter, FocusHandle, InputPreference,
    KeystrokeEvent, Pixels, Point, RenderImage, SharedString, Subscription,
    WeakEntity, WeakFocusHandle, Window, WindowId, px, size,
};

use super::{CloseReason, OverlayEvent, TooltipDismiss};
use crate::ThemeState;
use crate::backdrop_blur::{BackdropBlurCache, supports_backdrop_capture};

#[derive(Debug)]
pub(super) struct FocusScope {
    pub(super) id: SharedString,
    pub(super) root: FocusHandle,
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
    pub(super) popup: Option<FocusScope>,
    fallback: Option<WeakFocusHandle>,
    anchors: HashMap<SharedString, MeasuredAnchor>,
    frame: u64,
    key_subscription: Option<Subscription>,
    tooltip_dismiss: Option<(u64, TooltipDismiss)>,
    theme: Option<WeakEntity<ThemeState>>,
    pub(super) backdrop: BackdropBlurCache,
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

    pub(super) fn complete_pending_backdrop_capture(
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

    /// Overrides the focus target restored when the currently active popup
    /// closes. Has no effect when no popup scope is active.
    pub fn set_popup_restore_focus(&mut self, focus: &FocusHandle) {
        if let Some(popup) = self.popup.as_mut() {
            popup.restore = Some(focus.downgrade());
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

    pub(super) fn validate_anchor(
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

    pub(super) fn measure_anchor(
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
pub(super) fn cycle_within(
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
