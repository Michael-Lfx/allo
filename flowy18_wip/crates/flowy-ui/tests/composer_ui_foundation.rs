//! Public API integration tests for Slice 1A `flowy-ui` composer foundations:
//! - [`RichTextarea`], [`InlineTokenAppearance`], [`InlineTokenHandlers`],
//!   [`InputContent`] sync, and no-nested-`Role::Button` accessibility guard
//! - [`TextareaCaretAnchor`] caret and range window-space geometry
//! - [`flowy_ui::drawn_icon::DrawnIcon`] public self-hover & controller
//!   playback, `MotionPolicy::Reduced` zero-frame path, and cached sibling
//!   isolation
//! - [`flowy_ui::motion`] composer tokens and zero-overshoot primitives

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use flowy_ui::drawn_icon::{DrawnIcon, DrawnIconController, StrokeGlyph};
use flowy_ui::motion::{
    DRAW_STROKE, FlipState, SPARKLE_NOD, STOP_AFTER_SEND_GUARD,
    home_to_chat_flip, horizontal_flip_row, send_launch, soft_wrap_spring,
    sparkle_nod, text_crossfade, token_revive, token_settle,
};
use flowy_ui::{
    InlineToken, InlineTokenAppearance, InlineTokenHandlers, InputContent,
    MotionPolicy, ResolvedTheme, RichTextarea, TextareaCaretAnchor,
    ThemeOptions, icons,
};
use gpui::{
    AppContext, Context, Entity, EntityInputHandler as _, InteractiveElement,
    IntoElement, Modifiers, MouseMoveEvent, ParentElement, Render, Role,
    StatefulInteractiveElement, Styled, TestAppContext, VisualTestContext,
    Window, div, point, px,
};
use gpui_kit::base::input::TextareaState;
use gpui_kit::test::TestQueryExt as _;

fn draw(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

// ---------------------------------------------------------------------------
// 1. RichTextarea, InlineTokenAppearance, InlineTokenHandlers, A11y & Anchor
// ---------------------------------------------------------------------------

struct RichTextareaHarness {
    area: Entity<TextareaState>,
    theme: ResolvedTheme,
    clicks: Rc<RefCell<Vec<String>>>,
    hovers: Rc<RefCell<Vec<(String, bool)>>>,
}

impl Render for RichTextareaHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let clicks = self.clicks.clone();
        let hovers = self.hovers.clone();
        let handlers = InlineTokenHandlers::new()
            .on_click(move |ev, _window, _cx| {
                clicks.borrow_mut().push(ev.token().id().to_string());
            })
            .on_hover(move |ev, _window, _cx| {
                hovers
                    .borrow_mut()
                    .push((ev.token().id().to_string(), ev.is_hovered()));
            });
        div().w(px(260.)).h(px(140.)).child(
            RichTextarea::new(
                "composer-rich-textarea",
                &self.area,
                &self.theme,
            )
            .token_handlers(handlers),
        )
    }
}

#[gpui::test]
fn rich_textarea_syncs_content_fires_handlers_and_keeps_token_purely_visual(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let clicks = Rc::new(RefCell::new(Vec::new()));
    let hovers = Rc::new(RefCell::new(Vec::new()));

    let (view, cx) = cx.add_window_view({
        let clicks = clicks.clone();
        let hovers = hovers.clone();
        move |window, cx| RichTextareaHarness {
            area: cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true)),
            theme: ResolvedTheme::default(),
            clicks,
            hovers,
        }
    });

    let theme = ResolvedTheme::default();
    let appearance = InlineTokenAppearance::from_theme(&theme);
    assert_eq!(appearance.corner_radius, px(6.));
    assert_eq!(
        appearance.pill_height(theme.multiline_line_height()),
        theme.multiline_line_height() - px(2.)
    );

    let initial = InputContent::new("Check @spec.md please")
        .with_token(
            6..14,
            InlineToken::new("file:spec", "@spec.md").with_label("spec.md"),
        )
        .expect("valid token span");
    cx.update(|window, cx| {
        let area = view.read(cx).area.clone();
        RichTextarea::sync_content(&area, initial.clone(), window, cx);
        assert_eq!(RichTextarea::read_content(&area, cx), initial);
        window.draw(cx).clear(cx);
    });

    // Default pill stays strictly visual (0 nested observed Role::Button
    // children; gpui-base attaches the outer Button role + Click action).
    let token_bounds = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let nested_buttons = window
            .find_all_by_role(Role::Button)
            .into_iter()
            .filter(gpui_kit::test::ElementSnapshot::visible)
            .count();
        assert_eq!(
            nested_buttons, 0,
            "RichTextarea .token() pill must not nest interactive Role::Button children"
        );
        let area = view.read(cx).area.clone();
        let range = area.read(cx).tokens()[0].range();
        TextareaCaretAnchor::from_state_range(&area, &range, cx)
            .expect("laid-out token range must resolve anchor")
            .bounds()
    });

    cx.simulate_event(MouseMoveEvent {
        position: token_bounds.center(),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    draw(cx);
    cx.simulate_click(token_bounds.center(), Modifiers::default());
    draw(cx);
    assert_eq!(*clicks.borrow(), vec!["file:spec".to_owned()]);
    assert!(
        hovers
            .borrow()
            .iter()
            .any(|(id, entered)| id == "file:spec" && *entered)
    );

    // Deferred sync_tokens & insert_token handle SplitsSelection and CompositionActive.
    cx.update(|window, cx| {
        let area = view.read(cx).area.clone();
        area.update(cx, |state, cx| {
            state.set_value("visit https://flowy.ai now", window, cx);
            state.set_selected_range(9..9, cx);
        });
        let with_url = InputContent::new("visit https://flowy.ai now")
            .with_token(
                6..22,
                InlineToken::new("url:flowy", "https://flowy.ai"),
            )
            .expect("valid url range");

        assert_eq!(
            RichTextarea::sync_tokens(&area, with_url.clone(), cx),
            Ok(false)
        );
        assert_eq!(area.read(cx).tokens(), []);

        area.update(cx, |state, cx| {
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
        assert_eq!(RichTextarea::sync_tokens(&area, with_url, cx), Ok(true));
        assert_eq!(area.read(cx).tokens().len(), 1);

        area.update(cx, |state, cx| {
            state.replace_and_mark_text_in_range(
                None, "zhong", None, window, cx,
            );
        });
        assert_eq!(
            RichTextarea::insert_token(
                &area,
                None,
                InlineToken::new("skill:review", "/review"),
                window,
                cx,
            ),
            Ok(false)
        );
        area.update(cx, |state, cx| {
            state.replace_text_in_range(None, "中", window, cx);
        });
        assert_eq!(
            RichTextarea::insert_token(
                &area,
                None,
                InlineToken::new("skill:review", "/review"),
                window,
                cx,
            ),
            Ok(true)
        );
        assert_eq!(area.read(cx).tokens().len(), 2);
    });
}

#[gpui::test]
fn textarea_caret_anchor_tracks_caret_and_range_geometry(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let (view, cx) = cx.add_window_view(|window, cx| RichTextareaHarness {
        area: cx.new(|cx| TextareaState::new(window, cx).soft_wrap(true)),
        theme: ResolvedTheme::resolve(ThemeOptions::default(), true),
        clicks: Rc::new(RefCell::new(Vec::new())),
        hovers: Rc::new(RefCell::new(Vec::new())),
    });

    let (line1_anchor, line2_anchor, range_anchor) = cx.update(|window, cx| {
        let area = view.read(cx).area.clone();
        area.update(cx, |state, cx| {
            state.set_value("first line\nsecond @trigger", window, cx);
            state.set_selected_range(5..5, cx);
        });
        window.draw(cx).clear(cx);
        let first = TextareaCaretAnchor::from_state_caret(&area, cx)
            .expect("line 1 caret anchor must resolve");

        area.update(cx, |state, cx| {
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
        window.draw(cx).clear(cx);
        let second = TextareaCaretAnchor::from_state_caret(&area, cx)
            .expect("line 2 caret anchor must resolve");

        let trigger_start = "first line\nsecond ".len();
        let trigger_end = trigger_start + "@trigger".len();
        let range = TextareaCaretAnchor::from_state_range(
            &area,
            &(trigger_start..trigger_end),
            cx,
        )
        .expect("trigger range anchor must resolve");

        (first, second, range)
    });

    assert!(line2_anchor.bounds().origin.y > line1_anchor.bounds().origin.y);
    assert!(line2_anchor.line_height() > px(10.));
    assert!(
        line2_anchor.origin_below(px(4.)).y > line2_anchor.bounds().origin.y
    );
    assert!(
        line2_anchor.origin_above(px(4.)).y < line2_anchor.bounds().origin.y
    );
    assert!(range_anchor.bounds().size.width > px(0.));
}

struct BadNestedButtonHarness {
    area: Entity<TextareaState>,
}

impl Render for BadNestedButtonHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = ResolvedTheme::default();
        div().w(px(220.)).h(px(80.)).child(
            RichTextarea::new("bad-rich", &self.area, &theme).token(
                |ctx, _, _, _| {
                    div()
                        .id("nested-btn")
                        .role(Role::Button)
                        .child(ctx.token().label().clone())
                },
            ),
        )
    }
}

#[gpui::test]
#[should_panic(
    expected = "RichTextarea token renderer violated accessibility contract"
)]
fn rich_textarea_runtime_guard_panics_on_nested_button_in_debug(
    cx: &mut TestAppContext,
) {
    cx.update(gpui_kit::base::init);
    let (view, cx) = cx.add_window_view(|window, cx| BadNestedButtonHarness {
        area: cx.new(|cx| TextareaState::new(window, cx)),
    });
    cx.update(|window, cx| {
        let area = view.read(cx).area.clone();
        let content = InputContent::new("@a")
            .with_token(0..2, InlineToken::new("a", "@a"))
            .expect("valid token");
        RichTextarea::sync_content(&area, content, window, cx);
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
#[should_panic(
    expected = "RichTextarea token renderer violated accessibility contract"
)]
fn rich_textarea_runtime_guard_panics_on_any_element_nested_button_in_debug(
    cx: &mut TestAppContext,
) {
    struct BadAnyElementButtonHarness {
        area: Entity<TextareaState>,
    }

    impl Render for BadAnyElementButtonHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let theme = ResolvedTheme::default();
            div().w(px(220.)).h(px(80.)).child(
                RichTextarea::new("bad-rich-any", &self.area, &theme).token(
                    |ctx, _, _, _| {
                        div()
                            .id("nested-any-btn")
                            .role(Role::Button)
                            .child(ctx.token().label().clone())
                            .into_any_element()
                    },
                ),
            )
        }
    }

    cx.update(gpui_kit::base::init);
    let (view, cx) =
        cx.add_window_view(|window, cx| BadAnyElementButtonHarness {
            area: cx.new(|cx| TextareaState::new(window, cx)),
        });
    cx.update(|window, cx| {
        let area = view.read(cx).area.clone();
        let content = InputContent::new("@a")
            .with_token(0..2, InlineToken::new("a", "@a"))
            .expect("valid token");
        RichTextarea::sync_content(&area, content, window, cx);
        window.draw(cx).clear(cx);
    });
}

// ---------------------------------------------------------------------------
// 2. DrawnIcon Public Behavior (Self-Hover, Controller & Reduced Motion)
// ---------------------------------------------------------------------------

#[gpui::test]
fn drawn_icon_standalone_self_hover_draws_all_five_glyphs(
    cx: &mut TestAppContext,
) {
    struct AllGlyphsHarness;

    impl Render for AllGlyphsHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let mut row = div()
                .w(px(160.))
                .h(px(32.))
                .p(px(8.))
                .flex()
                .items_start()
                .gap(px(8.));
            for (idx, glyph) in StrokeGlyph::ALL.into_iter().enumerate() {
                row = row.child(
                    DrawnIcon::new(("glyph", idx), glyph)
                        .size(px(14.))
                        .policy(MotionPolicy::Full),
                );
            }
            row
        }
    }

    let (_view, cx) = cx.add_window_view(|_, _| AllGlyphsHarness);
    cx.run_until_parked();
    assert_eq!(cx.update(Window::simulate_next_frame), 0);

    // Hover directly over the first 14x14 glyph at (15, 15) inside p(8).
    cx.simulate_event(MouseMoveEvent {
        position: point(px(15.), px(15.)),
        pressed_button: None,
        modifiers: Modifiers::default(),
    });
    cx.run_until_parked();
    assert!(
        cx.update(Window::simulate_next_frame) > 0,
        "standalone self-hover over DrawnIcon must schedule stroke animation"
    );

    cx.executor().advance_clock(DRAW_STROKE);
    cx.update(Window::simulate_next_frame);
    cx.run_until_parked();
    assert_eq!(
        cx.update(Window::simulate_next_frame),
        0,
        "standalone self-hover DrawnIcon must settle cleanly after DRAW_STROKE"
    );
}

#[gpui::test]
fn drawn_icon_controller_drives_row_hover_without_rerendering_reduced_motion(
    cx: &mut TestAppContext,
) {
    struct ControllerHarness {
        policy: MotionPolicy,
        controller: Option<DrawnIconController>,
        renders: Rc<Cell<usize>>,
    }

    impl Render for ControllerHarness {
        fn render(
            &mut self,
            window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            self.renders.set(self.renders.get() + 1);
            let controller = self
                .controller
                .get_or_insert_with(|| {
                    DrawnIconController::use_for("row-icon", window, cx)
                })
                .clone();
            div().size(px(40.)).child(
                DrawnIcon::new("row-icon", StrokeGlyph::ShieldCheck)
                    .size(px(14.))
                    .policy(self.policy)
                    .controller(controller),
            )
        }
    }

    let renders = Rc::new(Cell::new(0));
    let (view, cx) = cx.add_window_view({
        let renders = renders.clone();
        move |_, _| ControllerHarness {
            policy: MotionPolicy::Reduced,
            controller: None,
            renders,
        }
    });
    cx.run_until_parked();
    let controller = cx
        .read_entity(&view, |view, _| view.controller.clone())
        .expect("controller initialized");
    let before = renders.get();

    cx.update(|_, cx| controller.set_hovered(true, cx));
    cx.run_until_parked();
    assert_eq!(cx.update(Window::simulate_next_frame), 0);
    assert_eq!(renders.get(), before);
}

// ---------------------------------------------------------------------------
// 3. Composer Motion Constants & Primitives (Full & Reduced)
// ---------------------------------------------------------------------------

struct MotionPrimitivesHarness {
    policy: MotionPolicy,
    target_height: f32,
    flip_state: FlipState,
    order: Vec<String>,
}

impl Render for MotionPrimitivesHarness {
    fn render(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = ResolvedTheme::default();
        self.flip_state.reconcile(&self.order, 64.0);
        let flip_offset = self.flip_state.offset_for("card-b");

        div()
            .w(px(360.))
            .h(px(360.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(sparkle_nod("m-sparkle", self.policy, icons::sparkles()))
            .child(text_crossfade(
                "m-crossfade",
                self.policy,
                div().child("Hi"),
            ))
            .child(token_settle("m-settle", self.policy, div().child("@a")))
            .child(token_revive(
                "m-revive",
                theme.focus_ring(),
                px(6.),
                self.policy,
                div().child("@b"),
            ))
            .child(soft_wrap_spring(
                "m-wrap",
                self.target_height,
                self.policy,
                div().size_full(),
            ))
            .child(send_launch("m-send", self.policy, div().child("Send")))
            .child(home_to_chat_flip(
                "m-home-flip",
                96.0,
                self.policy,
                div().child("Composer"),
            ))
            .child(horizontal_flip_row(
                "m-hflip",
                flip_offset,
                self.policy,
                div().w(px(60.)).h(px(24.)),
            ))
    }
}

#[gpui::test]
fn composer_motion_primitives_respect_constants_reduced_motion_and_settle(
    cx: &mut TestAppContext,
) {
    assert_eq!(DRAW_STROKE.as_millis(), 280);
    assert_eq!(SPARKLE_NOD.as_millis(), 320);
    assert_eq!(STOP_AFTER_SEND_GUARD.as_millis(), 400);

    let (_reduced_view, reduced_cx) =
        cx.add_window_view(|_, _| MotionPrimitivesHarness {
            policy: MotionPolicy::Reduced,
            target_height: 84.0,
            flip_state: FlipState::default(),
            order: vec!["card-a".into(), "card-b".into()],
        });
    reduced_cx.run_until_parked();
    assert_eq!(
        reduced_cx.update(Window::simulate_next_frame),
        0,
        "all composer motion primitives must schedule 0 frames under MotionPolicy::Reduced"
    );

    let (full_view, full_cx) =
        cx.add_window_view(|_, _| MotionPrimitivesHarness {
            policy: MotionPolicy::Full,
            target_height: 60.0,
            flip_state: FlipState::default(),
            order: vec!["card-a".into(), "card-b".into()],
        });
    full_cx.run_until_parked();
    full_view.update(full_cx, |view, cx| {
        view.target_height = 120.0;
        view.order = vec!["card-b".into()];
        cx.notify();
    });
    full_cx.run_until_parked();
    assert!(
        full_cx.update(Window::simulate_next_frame) > 0,
        "Full policy primitives must schedule animation frames"
    );

    let mut settled = false;
    for _ in 0..80 {
        full_cx.executor().advance_clock(Duration::from_millis(32));
        let callbacks = full_cx.update(Window::simulate_next_frame);
        full_cx.run_until_parked();
        if callbacks == 0 {
            settled = true;
            break;
        }
    }
    assert!(
        settled,
        "all composer motion primitives must settle cleanly"
    );
}
