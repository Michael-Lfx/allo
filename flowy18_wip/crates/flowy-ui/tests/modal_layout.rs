//! Pixel-level centering, viewport safety inset, radius, and split-pane stability
//! tests for [`ModalShell`] and [`SplitModalShell`].

use flowy_ui::{
    Button, ControlVariant, MODAL_VIEWPORT_INSET, ModalShell, ModalSize,
    SPLIT_MODAL_RAIL_WIDTH, SettingRow, SettingSection, SplitModalShell,
    ThemeOptions, UiContext,
};
use gpui::{
    AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Pixels,
    Render, Styled, TestAppContext, VisualTestContext, Window, WindowBounds,
    WindowOptions, div, px, size,
};

struct ModalHarness {
    ui: UiContext,
    size_tier: ModalSize,
    tall_body: bool,
    explicit_height: Option<Pixels>,
}

impl Render for ModalHarness {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.ui.overlays.update(cx, |host, cx| {
            host.begin_frame(window);
            host.set_modal(Some("modal-test".into()), window, cx);
        });
        let theme = self.ui.snapshot(cx);
        let body = if self.tall_body {
            div().w_full().h(px(1200.)).child("Overflowing content")
        } else {
            div().w_full().h(px(120.)).child("Compact content")
        };
        let mut shell = ModalShell::new("modal-panel", "Test modal")
            .size(self.size_tier)
            .title("Preferences")
            .close_button("Close", |_, _, _| {})
            .body(body)
            .footer(
                Button::new("confirm", "Confirm")
                    .variant(ControlVariant::Primary)
                    .render(&theme, |_, _, _| {}),
            )
            .debug_selector("modal-shell-panel");
        if let Some(h) = self.explicit_height {
            shell = shell.height(h);
        }
        div()
            .size_full()
            .relative()
            .child(shell.render(&theme, &self.ui, cx))
    }
}

struct SplitModalHarness {
    ui: UiContext,
    active_tab: usize,
}

impl Render for SplitModalHarness {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.ui.overlays.update(cx, |host, cx| {
            host.begin_frame(window);
            host.set_modal(Some("split-modal-test".into()), window, cx);
        });
        let theme = self.ui.snapshot(cx);
        let body = if self.active_tab == 0 {
            SettingSection::new("General")
                .child(
                    SettingRow::new("Language", div().child("English"))
                        .description("Interface language")
                        .render(&theme),
                )
                .render(&theme)
        } else {
            let mut section = SettingSection::new("Extended");
            for idx in 0..24 {
                section = section.child(
                    SettingRow::new(
                        format!("Option {idx}"),
                        div().child("Value"),
                    )
                    .description(
                        "Secondary helper copy for layout verification",
                    )
                    .render(&theme),
                );
            }
            section.render(&theme)
        };

        let shell = SplitModalShell::new("settings-split", "Settings")
            .title(if self.active_tab == 0 {
                "General"
            } else {
                "Extended"
            })
            .close_button("Close", |_, _, _| {})
            .rail_nav(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child("General")
                    .child("Extended"),
            )
            .body(body)
            .debug_selector("split-shell-panel")
            .rail_debug_selector("split-shell-rail")
            .pane_debug_selector("split-shell-pane");

        div()
            .size_full()
            .relative()
            .child(shell.render(&theme, &self.ui, cx))
    }
}

fn open_sized_window<V: Render + 'static>(
    cx: &TestAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut Context<'_, V>) -> V + 'static,
) -> (Entity<V>, VisualTestContext) {
    let mut view_slot = None;
    let mut window_slot = None;
    cx.update(|cx| {
        let bounds = Bounds::centered(None, size(px(width), px(height)), cx);
        let handle = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    ..WindowOptions::default()
                },
                |window, cx| {
                    let entity = cx.new(|cx| build(window, cx));
                    view_slot = Some(entity.clone());
                    entity
                },
            )
            .expect("test window opened");
        window_slot = Some(handle);
    });
    let view = view_slot.expect("view created");
    let handle = window_slot.expect("window handle created");
    let vcx = VisualTestContext::from_window(handle.into(), cx);
    (view, vcx)
}

fn settle_frames(vcx: &mut VisualTestContext) {
    for _ in 0..80 {
        vcx.executor()
            .advance_clock(std::time::Duration::from_millis(32));
        let callbacks = vcx.update(Window::simulate_next_frame);
        vcx.run_until_parked();
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        if callbacks == 0 {
            break;
        }
    }
    vcx.update(|window, cx| window.draw(cx).clear(cx));
}

fn assert_centered_with_inset(
    panel: Bounds<Pixels>,
    viewport: gpui::Size<Pixels>,
    context: &str,
) {
    let inset = MODAL_VIEWPORT_INSET;
    assert!(
        panel.left() >= inset - px(0.5),
        "{context}: left edge {:?} violates 24px inset (vp={viewport:?})",
        panel.left()
    );
    assert!(
        panel.right() <= viewport.width - inset + px(0.5),
        "{context}: right edge {:?} violates 24px inset (vp={viewport:?})",
        panel.right()
    );
    assert!(
        panel.top() >= inset - px(0.5),
        "{context}: top edge {:?} violates 24px inset (vp={viewport:?})",
        panel.top()
    );
    assert!(
        panel.bottom() <= viewport.height - inset + px(0.5),
        "{context}: bottom edge {:?} violates 24px inset (vp={viewport:?})",
        panel.bottom()
    );
    let expected_cx = viewport.width / 2.;
    let expected_cy = viewport.height / 2.;
    assert!(
        (panel.center().x - expected_cx).abs() <= px(1.),
        "{context}: panel not horizontally centered: {panel:?} vs vp={viewport:?}"
    );
    assert!(
        (panel.center().y - expected_cy).abs() <= px(1.),
        "{context}: panel not vertically centered: {panel:?} vs vp={viewport:?}"
    );
}

#[gpui::test]
fn modal_shell_centers_enforces_24px_inset_and_uses_16px_radius(
    cx: &TestAppContext,
) {
    // 1) Wide desktop viewport (1280x820): verify Compact, Medium, Large tiers & 16px radius.
    let (view, mut vcx) =
        open_sized_window(cx, 1280., 820., |_, cx| ModalHarness {
            ui: UiContext::new(ThemeOptions::default(), true, cx),
            size_tier: ModalSize::Compact,
            tall_body: false,
            explicit_height: None,
        });
    vcx.update(|_, cx| {
        assert_eq!(view.read(cx).ui.snapshot(cx).modal_radius(), px(16.));
    });

    for (tier, expected_w) in [
        (ModalSize::Compact, px(460.)),
        (ModalSize::Medium, px(640.)),
        (ModalSize::Large, px(960.)),
    ] {
        view.update(&mut vcx, |v, cx| {
            v.size_tier = tier;
            v.tall_body = false;
            v.explicit_height = None;
            cx.notify();
        });
        settle_frames(&mut vcx);
        let panel = vcx
            .debug_bounds("modal-shell-panel")
            .expect("modal panel bounds");
        let vp = vcx.update(|window, _| window.viewport_size());
        assert_centered_with_inset(panel, vp, &format!("wide-{tier:?}"));
        assert!(
            (panel.size.width - expected_w).abs() <= px(1.),
            "{tier:?} width expected {expected_w:?}, got {:?}",
            panel.size.width
        );
        assert!(
            panel.size.height > px(140.),
            "auto-height ModalShell must not collapse to zero: {panel:?}"
        );
    }

    // 2) Tight viewport (500x420) with overflowing body: clamps cleanly to viewport - 48px.
    let (narrow_view, mut narrow_vcx) =
        open_sized_window(cx, 500., 420., |_, cx| ModalHarness {
            ui: UiContext::new(ThemeOptions::default(), false, cx),
            size_tier: ModalSize::Large,
            tall_body: true,
            explicit_height: None,
        });
    let _ = narrow_view;
    settle_frames(&mut narrow_vcx);
    let panel = narrow_vcx
        .debug_bounds("modal-shell-panel")
        .expect("narrow modal panel bounds");
    let vp = narrow_vcx.update(|window, _| window.viewport_size());
    assert_centered_with_inset(panel, vp, "narrow-overflowing-large");
    assert!(
        (panel.size.width - (vp.width - MODAL_VIEWPORT_INSET * 2.)).abs()
            <= px(1.),
        "narrow Large modal should fill available width within 24px inset: {panel:?}"
    );
}

#[gpui::test]
fn split_modal_shell_fixes_rail_width_and_stays_stable_across_tabs(
    cx: &TestAppContext,
) {
    let (view, mut vcx) =
        open_sized_window(cx, 1280., 820., |_, cx| SplitModalHarness {
            ui: UiContext::new(ThemeOptions::default(), true, cx),
            active_tab: 0,
        });
    settle_frames(&mut vcx);

    vcx.update(|_, cx| {
        assert_eq!(view.read(cx).ui.snapshot(cx).modal_radius(), px(16.));
    });

    let vp = vcx.update(|window, _| window.viewport_size());
    let panel_tab0 = vcx
        .debug_bounds("split-shell-panel")
        .expect("split panel tab0");
    let rail_tab0 = vcx
        .debug_bounds("split-shell-rail")
        .expect("split rail tab0");
    let pane_tab0 = vcx
        .debug_bounds("split-shell-pane")
        .expect("split pane tab0");

    assert_centered_with_inset(panel_tab0, vp, "split-tab0");
    assert!(
        (panel_tab0.size.width - ModalSize::Large.max_width()).abs() <= px(1.),
        "SplitModalShell defaults to Large (960px): {panel_tab0:?}"
    );
    assert!(
        (rail_tab0.size.width - SPLIT_MODAL_RAIL_WIDTH).abs() <= px(1.),
        "left rail must stay fixed at 224px: {rail_tab0:?}"
    );
    assert!(
        pane_tab0.left() >= rail_tab0.right(),
        "right pane must sit to the right of left rail + divider"
    );

    // Switch to a long multi-row tab and verify zero layout jump.
    view.update(&mut vcx, |v, cx| {
        v.active_tab = 1;
        cx.notify();
    });
    settle_frames(&mut vcx);

    let panel_tab1 = vcx
        .debug_bounds("split-shell-panel")
        .expect("split panel tab1");
    let rail_tab1 = vcx
        .debug_bounds("split-shell-rail")
        .expect("split rail tab1");
    let pane_tab1 = vcx
        .debug_bounds("split-shell-pane")
        .expect("split pane tab1");

    assert_centered_with_inset(panel_tab1, vp, "split-tab1");
    for (name, a, b) in [
        ("panel", panel_tab0, panel_tab1),
        ("rail", rail_tab0, rail_tab1),
        ("pane", pane_tab0, pane_tab1),
    ] {
        assert!(
            (a.origin.x - b.origin.x).abs() <= px(0.5)
                && (a.origin.y - b.origin.y).abs() <= px(0.5)
                && (a.size.width - b.size.width).abs() <= px(0.5)
                && (a.size.height - b.size.height).abs() <= px(0.5),
            "SplitModalShell {name} jumped when switching tabs: {a:?} -> {b:?}"
        );
    }
}
