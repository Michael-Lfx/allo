//! Reusable thumbnail tile and responsive image grid primitives shared across
//! `composer/` and `feed/`.

use std::path::PathBuf;
use std::rc::Rc;

use flowy_ui as theme;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, ObjectFit, Pixels,
    SharedString, Window, div, img, prelude::*, px,
};

use super::thumbnail_cache::ThumbnailState;

/// Visual parameters for a single thumbnail tile.
#[derive(Clone, Debug)]
pub struct ThumbnailTileSpec {
    pub id: ElementId,
    pub debug_selector: Option<String>,
    pub width: Pixels,
    pub height: Pixels,
    pub radius: Pixels,
    pub aria_label: SharedString,
    pub fallback_label: SharedString,
    pub state: ThumbnailState,
}

/// Entry descriptor for [`render_thumbnail_grid`].
#[derive(Clone, Debug)]
pub struct ThumbnailGridItem {
    pub path: PathBuf,
    pub display_name: SharedString,
    pub aria_label: SharedString,
    pub state: ThumbnailState,
}

type TileClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Renders a single rounded thumbnail tile (`Loading` skeleton, `Ready` crisp
/// cover image, or `Unavailable` fail-closed fallback).
///
/// When `on_click` is `None`, the tile is purely visual (ZERO `Role::Button`),
/// allowing a parent interactive container (such as a tray card preview target)
/// to own accessibility role and click handling without nesting buttons.
#[must_use]
pub fn render_thumbnail_tile(
    spec: ThumbnailTileSpec,
    theme: theme::ResolvedTheme,
    on_click: Option<TileClickHandler>,
) -> AnyElement {
    let inner_radius = (spec.radius - px(1.)).max(px(0.));
    let show_caption = f32::from(spec.width) >= 96.0;
    let unavailable = spec.state.is_unavailable();

    let body = match spec.state {
        ThumbnailState::Ready(image) => img(image)
            .size_full()
            .rounded(inner_radius)
            .object_fit(ObjectFit::Cover)
            .into_any_element(),
        ThumbnailState::Loading => div()
            .size_full()
            .bg(theme.soft())
            .flex()
            .items_center()
            .justify_center()
            .child(
                crate::file_kind::FileKind::Image
                    .icon()
                    .size(px(16.))
                    .opacity(0.65),
            )
            .into_any_element(),
        ThumbnailState::Unavailable => {
            let mut fallback = div()
                .size_full()
                .px(px(6.))
                .bg(theme.danger_bg())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(4.))
                .child(
                    theme::icons::circle_alert()
                        .size(px(15.))
                        .text_color(theme.danger()),
                );
            if show_caption {
                fallback = fallback.child(
                    div()
                        .w_full()
                        .text_center()
                        .font(theme::ui_font())
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.danger())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(spec.fallback_label),
                );
            }
            fallback.into_any_element()
        }
    };

    let border_color = if unavailable {
        theme.danger().opacity(0.45)
    } else {
        theme.hairline()
    };
    let bg_color = if unavailable {
        theme.danger_bg()
    } else {
        theme.soft()
    };
    let hover_border = theme.focus_ring();

    if let Some(handler) = on_click
        && !unavailable
    {
        let mut btn = theme::interactive(spec.id, spec.aria_label, &theme)
            .w(spec.width)
            .h(spec.height)
            .flex_none()
            .rounded(spec.radius)
            .border_1()
            .border_color(border_color)
            .bg(bg_color)
            .overflow_hidden()
            .cursor_pointer()
            .hover(move |s| s.border_color(hover_border))
            .child(body)
            .on_click(move |ev, window, cx| handler(ev, window, cx));
        if let Some(sel) = spec.debug_selector {
            btn = btn.debug_selector(move || sel.clone());
        }
        return btn.into_any_element();
    }

    let mut frame = div()
        .id(spec.id)
        .w(spec.width)
        .h(spec.height)
        .flex_none()
        .rounded(spec.radius)
        .border_1()
        .border_color(border_color)
        .bg(bg_color)
        .overflow_hidden()
        .child(body);
    if let Some(sel) = spec.debug_selector {
        frame = frame.debug_selector(move || sel.clone());
    }
    frame.into_any_element()
}

/// Renders a responsive image thumbnail grid (`1` large rounded preview or
/// `2..=4` compact multi-tile grid) emitting `on_preview(path)` on click.
#[allow(dead_code)] // Wired into feed/user_bubble.rs in PR-A Commit 3.
#[must_use]
pub fn render_thumbnail_grid(
    id_prefix: &'static str,
    items: Vec<ThumbnailGridItem>,
    theme: theme::ResolvedTheme,
    on_preview: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let single = items.len() == 1;
    let (tile_w, tile_h, radius) = if single {
        (px(220.), px(148.), theme.radius_card())
    } else {
        (px(116.), px(88.), theme.radius_control())
    };
    let on_preview = Rc::new(on_preview);
    let mut grid = div()
        .id(SharedString::from(format!("{id_prefix}-grid")))
        .debug_selector(move || format!("{id_prefix}-grid"))
        .max_w(px(252.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.));

    for (idx, item) in items.into_iter().enumerate() {
        let path = item.path;
        let cb = Rc::clone(&on_preview);
        let tile = render_thumbnail_tile(
            ThumbnailTileSpec {
                id: ElementId::Name(SharedString::from(format!(
                    "{id_prefix}-tile-{idx}"
                ))),
                debug_selector: Some(format!("{id_prefix}-tile-{idx}")),
                width: tile_w,
                height: tile_h,
                radius,
                aria_label: item.aria_label,
                fallback_label: item.display_name,
                state: item.state,
            },
            theme,
            Some(Box::new(move |_, window, cx| {
                cb(path.clone(), window, cx);
            })),
        );
        grid = grid.child(tile);
    }
    grid.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, Role, Window};
    use gpui_kit::test::TestQueryExt as _;
    use image::{Frame, Rgba, RgbaImage};
    use std::cell::RefCell;
    use std::sync::Arc;

    struct GridHarness {
        theme: theme::ResolvedTheme,
        items: Vec<ThumbnailGridItem>,
        clicked: Rc<RefCell<Vec<PathBuf>>>,
    }

    impl Render for GridHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let clicked = Rc::clone(&self.clicked);
            div().p(px(12.)).child(render_thumbnail_grid(
                "test-media",
                self.items.clone(),
                self.theme,
                move |path, _, _| clicked.borrow_mut().push(path),
            ))
        }
    }

    fn dummy_render_image() -> Arc<gpui::RenderImage> {
        let rgba = RgbaImage::from_pixel(32, 32, Rgba([40, 120, 220, 255]));
        Arc::new(gpui::RenderImage::new(vec![Frame::new(rgba)]))
    }

    #[gpui::test]
    fn grid_renders_single_large_vs_compact_multi_and_dispatches_click(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::base::init);
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let img = dummy_render_image();

        let (view, vcx) = cx.add_window_view({
            let clicked = Rc::clone(&clicked);
            let img = img.clone();
            move |_, cx| {
                let ui = theme::UiContext::new(
                    theme::ThemeOptions::default(),
                    true,
                    cx,
                );
                GridHarness {
                    theme: ui.snapshot(cx),
                    items: vec![ThumbnailGridItem {
                        path: PathBuf::from("/tmp/hero.png"),
                        display_name: "hero.png".into(),
                        aria_label: "Preview hero.png".into(),
                        state: ThumbnailState::Ready(img),
                    }],
                    clicked,
                }
            }
        });

        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let single_bounds = vcx
            .debug_bounds("test-media-tile-0")
            .expect("single tile bounds");
        assert!(f32::from(single_bounds.size.width) >= 210.0);

        // Click ready tile -> invokes preview callback.
        vcx.simulate_click(single_bounds.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            clicked.borrow().as_slice(),
            &[PathBuf::from("/tmp/hero.png")]
        );

        // Switch to 3 items (1 Ready, 1 Loading, 1 Unavailable) -> compact grid
        // and Unavailable tile is non-interactive (only 2 Role::Button nodes).
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.items = vec![
                    ThumbnailGridItem {
                        path: PathBuf::from("/tmp/a.png"),
                        display_name: "a.png".into(),
                        aria_label: "Preview a.png".into(),
                        state: ThumbnailState::Ready(img.clone()),
                    },
                    ThumbnailGridItem {
                        path: PathBuf::from("/tmp/b.png"),
                        display_name: "b.png".into(),
                        aria_label: "Preview b.png".into(),
                        state: ThumbnailState::Loading,
                    },
                    ThumbnailGridItem {
                        path: PathBuf::from("/tmp/missing.png"),
                        display_name: "missing.png".into(),
                        aria_label: "Preview missing.png".into(),
                        state: ThumbnailState::Unavailable,
                    },
                ];
                cx.notify();
            });
            window.draw(cx).clear(cx);
            let buttons = window.find_all_by_role(Role::Button);
            assert_eq!(
                buttons.len(),
                2,
                "Unavailable thumbnail tile must stay non-interactive"
            );
        });
        let multi_bounds = vcx
            .debug_bounds("test-media-tile-0")
            .expect("compact multi tile bounds");
        assert!(
            f32::from(multi_bounds.size.width)
                < f32::from(single_bounds.size.width),
            "multi-image grid tile must be more compact than single preview"
        );
    }
}
