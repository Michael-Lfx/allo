use super::*;
use crate::{ThemeMode, ThemeOptions};
use gpui::{Context, Render, TestAppContext};

#[test]
fn accesskit_offset_roundtrip_scales_for_dpi() {
    for scale in [1.0_f32, 1.25, 1.5, 2.0] {
        let (min, cur, max) = gpui_offset_to_accesskit(-120.0, 480.0, scale);
        assert_eq!(min, 0.0);
        assert!((cur - f64::from(120.0 * scale)).abs() < 1e-4);
        assert!((max - f64::from(480.0 * scale)).abs() < 1e-4);
        let roundtrip = accesskit_offset_to_gpui(cur, 480.0, scale);
        assert!((roundtrip - (-120.0)).abs() < 1e-3);
    }
    assert_eq!(gpui_offset_to_accesskit(15.0, 0.0, 1.25), (0.0, 0.0, 0.0));
    assert_eq!(accesskit_offset_to_gpui(f64::NAN, 100.0, 1.0), 0.0);
    assert_eq!(accesskit_offset_to_gpui(9999.0, 200.0, 2.0), -200.0);
}

#[test]
fn step_and_percent_helpers_clamp_within_bounds() {
    let vp_f = gpui::size(300.0_f32, 200.0_f32);
    let max_f = gpui::size(100.0_f32, 500.0_f32);

    let down_item = step_scroll_offset(
        point(0.0, 0.0),
        max_f,
        vp_f,
        accesskit::Action::ScrollDown,
        Some(accesskit::ScrollUnit::Item),
    );
    assert_eq!(down_item, point(0.0, -A11Y_SCROLL_ITEM_PX));

    let down_page = step_scroll_offset(
        point(0.0, 0.0),
        max_f,
        vp_f,
        accesskit::Action::ScrollDown,
        Some(accesskit::ScrollUnit::Page),
    );
    assert_eq!(down_page, point(0.0, -(200.0 * A11Y_SCROLL_PAGE_RATIO)));

    let up_clamped = step_scroll_offset(
        point(0.0, -20.0),
        max_f,
        vp_f,
        accesskit::Action::ScrollUp,
        Some(accesskit::ScrollUnit::Page),
    );
    assert_eq!(up_clamped, point(0.0, 0.0));

    assert!((gpui_offset_to_percent(-125.0, 500.0) - 25.0).abs() < 1e-6);
    assert_eq!(percent_to_gpui_offset(50.0, 500.0), -250.0);
    assert_eq!(percent_to_gpui_offset(150.0, 500.0), -500.0);
    assert_eq!(percent_to_gpui_offset(-10.0, 500.0), 0.0);
}

struct ScrollAreaHarness {
    theme: ResolvedTheme,
    fixed_handle: ScrollHandle,
    max_h_handle: ScrollHandle,
    item_count: usize,
}

impl Render for ScrollAreaHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let mut bounded = scroll_area("test-max-h", &self.theme)
            .track_scroll(&self.max_h_handle)
            .max_h_viewport(px(240.0))
            .a11y_label("Max height scroll")
            .viewport_style(|v| v.flex().flex_col().gap(px(4.0)));
        for idx in 0..self.item_count {
            bounded = bounded.child(
                div()
                    .id(("bounded-item", idx))
                    .h(px(40.0))
                    .flex_none()
                    .debug_selector(move || format!("bounded-{idx}")),
            );
        }

        div()
            .id("root")
            .size_full()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div().h(px(200.0)).flex().flex_col().child(
                    scroll_area("test-fixed", &self.theme)
                        .track_scroll(&self.fixed_handle)
                        .a11y_label("Fixed scroll")
                        .scrollbar_inset(px(8.0))
                        .flex_1()
                        .min_h_0()
                        .child(div().h(px(700.0)).w_full().debug_selector(
                            || "fixed-tall-content".to_owned(),
                        )),
                ),
            )
            .child(bounded)
    }
}

#[gpui::test]
fn scroll_area_preserves_bounds_max_h_shrink_wrap_and_scroll_to_item(
    cx: &mut TestAppContext,
) {
    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        false,
    );
    let (view, vcx) = cx.add_window_view(|_, _| ScrollAreaHarness {
        theme: dark,
        fixed_handle: ScrollHandle::new(),
        max_h_handle: ScrollHandle::new(),
        item_count: 2,
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let fixed_bounds = view.read_with(vcx, |h, _| h.fixed_handle.bounds());
    let fixed_max = view.read_with(vcx, |h, _| h.fixed_handle.max_offset());
    assert_eq!(fixed_bounds.size.height, px(200.0));
    assert!(fixed_max.y > px(400.0));

    // 2 items * 40px + 4px gap = 84px < 240px: shrink-wraps instead of stretching or collapsing.
    let small_bounds = view.read_with(vcx, |h, _| h.max_h_handle.bounds());
    let small_max = view.read_with(vcx, |h, _| h.max_h_handle.max_offset());
    assert!(small_bounds.size.height > px(70.0));
    assert!(small_bounds.size.height < px(120.0));
    assert_eq!(small_max.y, px(0.0));

    // Grow to 15 items (> 600px): caps at 240px and supports `scroll_to_item`.
    view.update(vcx, |h, cx| {
        h.item_count = 15;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let large_bounds = view.read_with(vcx, |h, _| h.max_h_handle.bounds());
    let large_max = view.read_with(vcx, |h, _| h.max_h_handle.max_offset());
    assert_eq!(large_bounds.size.height, px(240.0));
    assert!(large_max.y > px(300.0));

    view.read_with(vcx, |h, _| h.max_h_handle.scroll_to_item(14));
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let scrolled_offset = view.read_with(vcx, |h, _| h.max_h_handle.offset());
    assert!(scrolled_offset.y < px(-200.0));
}

#[gpui::test]
fn scroll_area_forwards_on_scroll_listener(cx: &mut TestAppContext) {
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent};
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    struct OnScrollHarness {
        theme: ResolvedTheme,
        handle: ScrollHandle,
        calls: Arc<AtomicUsize>,
        offset_updated_before_cb: Arc<AtomicBool>,
    }

    impl gpui::Render for OnScrollHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            let calls = Arc::clone(&self.calls);
            let cb_handle = self.handle.clone();
            let updated = Arc::clone(&self.offset_updated_before_cb);
            div().w(px(300.)).h(px(200.)).flex().flex_col().child(
                scroll_area("test-on-scroll", &self.theme)
                    .track_scroll(&self.handle)
                    .a11y_label("Test scroll listener")
                    .flex_1()
                    .min_h_0()
                    .on_scroll(move |_event, _window, _cx| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        if cb_handle.offset().y < px(0.) {
                            updated.store(true, Ordering::Relaxed);
                        }
                    })
                    .child(div().h(px(700.)).w_full()),
            )
        }
    }

    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        false,
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let offset_updated_before_cb = Arc::new(AtomicBool::new(false));
    let (view, vcx) = cx.add_window_view(|_, _| OnScrollHarness {
        theme: dark,
        handle: ScrollHandle::new(),
        calls: Arc::clone(&calls),
        offset_updated_before_cb: Arc::clone(&offset_updated_before_cb),
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let center = view.read_with(vcx, |h, _| h.handle.bounds().center());
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: center,
                delta: ScrollDelta::Pixels(point(px(0.), px(-48.))),
                ..Default::default()
            }),
            cx,
        );
    });
    assert!(
        calls.load(Ordering::Relaxed) >= 1,
        "on_scroll callback must fire on viewport wheel input"
    );
    assert!(
        offset_updated_before_cb.load(Ordering::Relaxed),
        "scroller must update handle.offset() before on_scroll runs"
    );
}

#[test]
fn inset_scrollbar_handle_preserves_zero_overflow_and_full_extent() {
    use gpui::size;
    use std::cell::Cell;
    use std::rc::Rc;

    #[derive(Clone)]
    struct FakeHandle {
        vp: Bounds<Pixels>,
        content: Size<Pixels>,
        offset: Rc<Cell<Point<Pixels>>>,
    }

    impl ScrollbarHandle for FakeHandle {
        fn viewport_bounds(&self) -> Bounds<Pixels> {
            self.vp
        }
        fn offset(&self) -> Point<Pixels> {
            self.offset.get()
        }
        fn set_offset(&self, offset: Point<Pixels>) {
            self.offset.set(offset);
        }
        fn content_size(&self) -> Size<Pixels> {
            self.content
        }
    }

    let fitting = InsetScrollbarHandle {
        inner: FakeHandle {
            vp: Bounds::new(point(px(10.), px(20.)), size(px(260.), px(400.))),
            content: size(px(260.), px(400.)),
            offset: Rc::new(Cell::new(point(px(0.), px(0.)))),
        },
        axis: ScrollbarAxis::Vertical,
        inset: px(8.),
    };
    assert_eq!(fitting.viewport_bounds().origin.y, px(28.));
    assert_eq!(fitting.viewport_bounds().size.height, px(384.));
    assert!(
        fitting.content_size().height <= fitting.viewport_bounds().size.height
    );

    let overflowing = InsetScrollbarHandle {
        inner: FakeHandle {
            vp: Bounds::new(point(px(10.), px(20.)), size(px(260.), px(400.))),
            content: size(px(260.), px(650.)),
            offset: Rc::new(Cell::new(point(px(0.), px(0.)))),
        },
        axis: ScrollbarAxis::Vertical,
        inset: px(8.),
    };
    let overflow_vp = overflowing.viewport_bounds();
    let overflow_content = overflowing.content_size();
    assert_eq!(overflow_vp.size.height, px(384.));
    assert_eq!(overflow_content.height - overflow_vp.size.height, px(250.));

    let tiny = InsetScrollbarHandle {
        inner: FakeHandle {
            vp: Bounds::new(point(px(0.), px(0.)), size(px(100.), px(12.))),
            content: size(px(100.), px(12.)),
            offset: Rc::new(Cell::new(point(px(0.), px(0.)))),
        },
        axis: ScrollbarAxis::Vertical,
        inset: px(8.),
    };
    assert_eq!(tiny.viewport_bounds().size.height, px(0.));
    assert_eq!(tiny.content_size().height, px(0.));

    let horiz_short = InsetScrollbarHandle {
        inner: FakeHandle {
            vp: Bounds::new(point(px(10.), px(20.)), size(px(260.), px(12.))),
            content: size(px(500.), px(12.)),
            offset: Rc::new(Cell::new(point(px(0.), px(0.)))),
        },
        axis: ScrollbarAxis::Horizontal,
        inset: px(8.),
    };
    assert_eq!(horiz_short.viewport_bounds().origin.x, px(18.));
    assert_eq!(horiz_short.viewport_bounds().size.width, px(244.));
    assert_eq!(horiz_short.viewport_bounds().size.height, px(12.));
    assert_eq!(
        horiz_short.content_size().width
            - horiz_short.viewport_bounds().size.width,
        px(240.)
    );
}

#[gpui::test]
fn scroll_area_max_h_viewport_preserves_explicit_width(
    cx: &mut TestAppContext,
) {
    struct WidthHarness {
        theme: ResolvedTheme,
        handle: ScrollHandle,
    }

    impl gpui::Render for WidthHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            div().w(px(600.)).h(px(400.)).flex().flex_col().child(
                scroll_area("test-explicit-width", &self.theme)
                    .track_scroll(&self.handle)
                    .w(px(280.))
                    .max_h_viewport(px(200.))
                    .child(div().h(px(500.)).w_full()),
            )
        }
    }

    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        false,
    );
    let (view, vcx) = cx.add_window_view(|_, _| WidthHarness {
        theme: dark,
        handle: ScrollHandle::new(),
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = view.read_with(vcx, |h, _| h.handle.bounds());
    assert_eq!(bounds.size.width, px(280.0));
    assert_eq!(bounds.size.height, px(200.0));
}

#[gpui::test]
fn scroll_area_horizontal_preserves_intrinsic_height_and_overflows(
    cx: &mut TestAppContext,
) {
    struct HorizontalHarness {
        theme: ResolvedTheme,
        handle: ScrollHandle,
    }

    impl gpui::Render for HorizontalHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            div().w(px(240.)).h(px(300.)).flex().flex_col().child(
                scroll_area("test-horizontal-scroll", &self.theme)
                    .horizontal()
                    .track_scroll(&self.handle)
                    .a11y_label("Test horizontal scroll area")
                    .w_full()
                    .viewport_style(|s| s.pb(px(14.)))
                    .child(div().w(px(640.)).h(px(56.))),
            )
        }
    }

    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        false,
    );
    let (view, vcx) = cx.add_window_view(|_, _| HorizontalHarness {
        theme: dark,
        handle: ScrollHandle::new(),
    });

    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = view.read_with(vcx, |h, _| h.handle.bounds());
    let max_offset = view.read_with(vcx, |h, _| h.handle.max_offset());
    assert!(
        bounds.size.height >= px(56.0),
        "horizontal auto-height ScrollArea must not collapse in flex_col; got {:?}",
        bounds.size
    );
    assert!(
        max_offset.x > px(300.0),
        "horizontal ScrollArea must expose horizontal overflow; got {max_offset:?}",
    );
}

#[gpui::test]
fn install_scrollbar_motion_respects_motion_policy(cx: &TestAppContext) {
    cx.update(|cx| {
        install_scrollbar_motion(cx, MotionPolicy::Full);
        let motion = BaseTheme::global(cx).scrollbar.motion();
        assert_eq!(motion.enter(), crate::motion::FAST);
        assert_eq!(motion.exit(), crate::motion::FAST);
        assert_eq!(motion.expand(), crate::motion::FAST);

        install_scrollbar_motion(cx, MotionPolicy::Reduced);
        let reduced = BaseTheme::global(cx).scrollbar.motion();
        assert_eq!(reduced.enter(), Duration::ZERO);
        assert_eq!(reduced.exit(), Duration::ZERO);
        assert_eq!(reduced.expand(), Duration::ZERO);
    });
}

#[test]
fn scroll_area_defaults_to_hover_and_accepts_overrides() {
    let theme = ResolvedTheme::default();
    let default_area = scroll_area("default-vis", &theme);
    assert_eq!(default_area.mode, ScrollbarMode::Hover);

    let always_area =
        scroll_area("always-vis", &theme).scrollbar_mode(ScrollbarMode::Always);
    assert_eq!(always_area.mode, ScrollbarMode::Always);

    let scrolling_area = scroll_area("scrolling-vis", &theme)
        .scrollbar_mode(ScrollbarMode::Scrolling);
    assert_eq!(scrolling_area.mode, ScrollbarMode::Scrolling);
}

#[gpui::test]
fn nested_contain_scroll_blocks_outer_wheel_in_both_directions_and_at_bounds(
    cx: &mut TestAppContext,
) {
    use gpui::{PlatformInput, ScrollDelta, ScrollEvent};

    struct NestedHarness {
        theme: ResolvedTheme,
        outer: ScrollHandle,
        inner: ScrollHandle,
        inner_content_h: Pixels,
    }

    impl gpui::Render for NestedHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl IntoElement {
            div().w(px(320.)).h(px(260.)).flex().flex_col().child(
                scroll_area("nested-outer", &self.theme)
                    .track_scroll(&self.outer)
                    .a11y_label("Outer board")
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(div().w_full().h(px(300.)))
                            .child(
                                div().w_full().h(px(140.)).child(
                                    scroll_area("nested-inner", &self.theme)
                                        .track_scroll(&self.inner)
                                        .a11y_label("Inner ledger")
                                        .w_full()
                                        .h_full()
                                        .contain_scroll()
                                        .child(
                                            div()
                                                .w_full()
                                                .h(self.inner_content_h),
                                        ),
                                ),
                            ),
                    ),
            )
        }
    }

    let dark = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            ..ThemeOptions::default()
        },
        false,
    );

    // 1. Overflowing inner pane: traps wheel down, wheel up from bottom,
    //    and wheel up at top boundary without moving outer pane.
    let (view, vcx) = cx.add_window_view(|_, _| NestedHarness {
        theme: dark,
        outer: ScrollHandle::new(),
        inner: ScrollHandle::new(),
        inner_content_h: px(600.),
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let outer_max_y = view.read_with(vcx, |h, _| h.outer.max_offset().y);
    let inner_max_y = view.read_with(vcx, |h, _| h.inner.max_offset().y);
    assert!(outer_max_y > px(100.), "outer must overflow");
    assert!(inner_max_y > px(200.), "inner must overflow");

    // Scroll outer all the way to bottom so inner is centered in viewport.
    view.read_with(vcx, |h, _| {
        h.outer.set_offset(point(px(0.), -outer_max_y));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let inner_center = view.read_with(vcx, |h, _| h.inner.bounds().center());

    // Wheel down over inner -> inner moves down, outer stays pinned.
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: inner_center,
                delta: ScrollDelta::Pixels(point(px(0.), px(-96.))),
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    });
    let (outer_y, inner_y) =
        view.read_with(vcx, |h, _| (h.outer.offset().y, h.inner.offset().y));
    assert!(inner_y < px(-40.), "inner should scroll down: {inner_y:?}");
    assert!(
        (outer_y + outer_max_y).abs() <= px(0.5),
        "outer must stay pinned on inner wheel down: {outer_y:?}"
    );

    // Pin inner to bottom, then wheel UP over inner -> inner scrolls up,
    // outer MUST NOT scroll up (reproduces ledger bug).
    view.read_with(vcx, |h, _| {
        h.inner.set_offset(point(px(0.), -inner_max_y));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: inner_center,
                delta: ScrollDelta::Pixels(point(px(0.), px(64.))),
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    });
    let (outer_y, inner_y) =
        view.read_with(vcx, |h, _| (h.outer.offset().y, h.inner.offset().y));
    assert!(
        inner_y > -inner_max_y + px(20.),
        "inner must scroll up from bottom: {inner_y:?} vs -{inner_max_y:?}"
    );
    assert!(
        (outer_y + outer_max_y).abs() <= px(0.5),
        "outer must stay pinned on inner wheel up: {outer_y:?} vs -{outer_max_y:?}"
    );

    // Pin inner to top (0), then wheel UP again -> locked at boundary,
    // outer STILL must not move.
    view.read_with(vcx, |h, _| {
        h.inner.set_offset(point(px(0.), px(0.)));
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    vcx.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: inner_center,
                delta: ScrollDelta::Pixels(point(px(0.), px(64.))),
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    });
    let (outer_y, inner_y) =
        view.read_with(vcx, |h, _| (h.outer.offset().y, h.inner.offset().y));
    assert_eq!(inner_y, px(0.), "inner stays clamped at top");
    assert!(
        (outer_y + outer_max_y).abs() <= px(0.5),
        "outer must stay locked at inner top boundary: {outer_y:?}"
    );

    // 2. Non-overflowing inner pane: wheel passes through to outer board.
    let (view2, vcx2) = cx.add_window_view(|_, _| NestedHarness {
        theme: dark,
        outer: ScrollHandle::new(),
        inner: ScrollHandle::new(),
        inner_content_h: px(60.),
    });
    vcx2.update(|window, cx| window.draw(cx).clear(cx));
    let outer_max2 = view2.read_with(vcx2, |h, _| h.outer.max_offset().y);
    assert_eq!(
        view2.read_with(vcx2, |h, _| h.inner.max_offset().y),
        px(0.),
        "short inner should not overflow"
    );
    view2.read_with(vcx2, |h, _| {
        h.outer.set_offset(point(px(0.), -outer_max2));
    });
    vcx2.update(|window, cx| window.draw(cx).clear(cx));
    let inner_center2 = view2.read_with(vcx2, |h, _| h.inner.bounds().center());
    vcx2.update(|window, cx| {
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: inner_center2,
                delta: ScrollDelta::Pixels(point(px(0.), px(64.))),
                ..Default::default()
            }),
            cx,
        );
        window.draw(cx).clear(cx);
    });
    let outer_y2 = view2.read_with(vcx2, |h, _| h.outer.offset().y);
    assert!(
        outer_y2 > -outer_max2 + px(20.),
        "non-overflowing inner must let wheel scroll outer: {outer_y2:?} vs -{outer_max2:?}"
    );
}

#[test]
fn should_contain_scroll_event_respects_overflow_and_axis() {
    assert!(should_contain_scroll_event(
        point(px(0.), px(120.)),
        ScrollbarAxis::Vertical,
        point(px(0.), px(-24.)),
    ));
    assert!(!should_contain_scroll_event(
        point(px(0.), px(0.5)),
        ScrollbarAxis::Vertical,
        point(px(0.), px(-24.)),
    ));
    assert!(!should_contain_scroll_event(
        point(px(0.), px(120.)),
        ScrollbarAxis::Vertical,
        point(px(24.), px(0.)),
    ));
    assert!(should_contain_scroll_event(
        point(px(120.), px(0.)),
        ScrollbarAxis::Horizontal,
        point(px(0.), px(-24.)),
    ));
    assert!(should_contain_scroll_event(
        point(px(120.), px(0.)),
        ScrollbarAxis::Both,
        point(px(-16.), px(0.)),
    ));
    assert!(!should_contain_scroll_event(
        point(px(120.), px(0.)),
        ScrollbarAxis::Both,
        point(px(0.), px(-16.)),
    ));
    assert!(!should_contain_scroll_event(
        point(px(120.), px(120.)),
        ScrollbarAxis::Both,
        point(px(0.), px(0.)),
    ));
}
