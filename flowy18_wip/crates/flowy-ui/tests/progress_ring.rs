//! Public contract tests for [`flowy_ui::ProgressRing`] and [`flowy_ui::icons::eye_off`].

use flowy_ui::{ProgressRing, ThemeOptions, UiContext, anchor_trigger, icons};
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, Render, Styled,
    TestAppContext, Window, div, px, rgb,
};

struct RingHarness {
    ui: UiContext,
    progress: f32,
}

impl Render for RingHarness {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.ui
            .overlays
            .update(cx, |host, _| host.begin_frame(window));
        let palette = self.ui.snapshot(cx);
        div()
            .id("ring-harness-root")
            .size_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(anchor_trigger(
                div().id("ring-slot").child(ProgressRing::new(
                    16.0,
                    2.0,
                    self.progress,
                    palette.control_border(),
                    palette.viz_ctx_normal(),
                )),
                "ring-slot-anchor",
                &self.ui,
            ))
            .child(
                icons::eye_off()
                    .size(px(14.))
                    .text_color(palette.status_attention()),
            )
    }
}

#[test]
fn progress_ring_sanitizes_non_finite_and_out_of_range_inputs() {
    let track = rgb(0x00cc_cccc);
    let fill = rgb(0x0033_3333);

    let invalid =
        ProgressRing::new(f32::NAN, f32::INFINITY, f32::NAN, track, fill);
    assert_eq!(invalid.diameter(), 16.0);
    assert_eq!(invalid.thickness(), 2.0);
    assert_eq!(invalid.progress(), 0.0);

    let clamped_low = ProgressRing::new(-4.0, 0.1, -0.5, track, fill);
    assert_eq!(clamped_low.diameter(), 8.0);
    assert_eq!(clamped_low.thickness(), 1.0);
    assert_eq!(clamped_low.progress(), 0.0);

    let clamped_high = ProgressRing::new(16.0, 20.0, 1.75, track, fill);
    assert_eq!(clamped_high.diameter(), 16.0);
    assert!((clamped_high.thickness() - 7.2).abs() < 0.01);
    assert_eq!(clamped_high.progress(), 1.0);
}

#[gpui::test]
fn progress_ring_measures_16x16_and_paints_cleanly_in_light_and_dark(
    cx: &mut TestAppContext,
) {
    let (view, vcx) = cx.add_window_view(|_, cx| RingHarness {
        ui: UiContext::new(ThemeOptions::default(), false, cx),
        progress: 0.0,
    });

    for dark in [false, true] {
        for progress in [0.0_f32, 0.42, 1.0] {
            vcx.update(|window, cx| {
                view.update(cx, |harness, cx| {
                    harness.progress = progress;
                    harness.ui.theme.update(cx, |state, cx| {
                        state.update(ThemeOptions::default(), dark, cx);
                    });
                    cx.notify();
                });
                window.draw(cx).clear(cx);
            });

            let bounds = vcx.update(|_, cx| {
                view.read(cx)
                    .ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("ring-slot-anchor")
                    .expect("progress ring bounds recorded during prepaint")
            });
            assert_eq!(bounds.size.width, px(16.));
            assert_eq!(bounds.size.height, px(16.));
        }
    }
}
