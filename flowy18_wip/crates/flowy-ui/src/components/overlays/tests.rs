use std::sync::Arc;

use super::modal_shell::resolved_modal_backdrop;
use super::popover::resolve_popover_vertical;
use super::*;
use crate::UiContext;
use gpui::{
    Bounds, Context, Entity, FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke,
    Modifiers, Render, Role, Subscription, TestAppContext, VisualTestContext,
    Window, div, point, prelude::*, px, size,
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
    let background = cx.read_entity(&view, |view, _| view.background.clone());
    view.update(cx, |view, cx| {
        view.open = false;
        cx.notify();
    });
    draw(cx);
    assert!(cx.update(|window, _| background.is_focused(window)));
}

#[gpui::test]
fn point_anchor_survives_frames_until_popup_closes(cx: &mut TestAppContext) {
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
fn popover_vertical_flips_when_upper_space_is_tight_and_never_exceeds_side() {
    // Home composer `+` button sits near vertical center (~380px top,
    // ~412px bottom on an 820px viewport): prefer_above must flip below
    // where there is more room and clamp max_h strictly within space_below.
    let (above, max_h) = resolve_popover_vertical(380.0, 412.0, 820.0, true);
    assert!(!above);
    assert!(max_h <= 820.0 - 412.0 - 12.0);

    // Chat composer at bottom (~750px top, ~782px bottom): stays above and
    // clamps strictly within space_above so it never overlaps the trigger.
    let (above, max_h) = resolve_popover_vertical(750.0, 782.0, 820.0, true);
    assert!(above);
    assert!(max_h <= 750.0 - 12.0);

    // Downward popover near bottom flips above when more room exists above.
    let (above, max_h) = resolve_popover_vertical(700.0, 732.0, 820.0, false);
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
    let overlays = cx.read_entity(&view, |view, _| view.ui.overlays.clone());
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
    let overlays = cx.read_entity(&view, |view, _| view.ui.overlays.clone());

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
    let overlays = cx.read_entity(&view, |view, _| view.ui.overlays.clone());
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
