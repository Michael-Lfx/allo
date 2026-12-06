//! Reusable thumbnail tile and responsive image grid shared by `flowy-composer`
//! and `flowy-studio` feeds.

use std::path::PathBuf;
use std::rc::Rc;

use flowy_ui as theme;
use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, ObjectFit, Pixels,
    Rgba, SharedString, Window, div, img, prelude::*, px,
};

use super::thumbnail_cache::ThumbnailState;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThumbnailFallbackTone {
    #[default]
    Calm,
    Danger,
}

#[derive(Clone, Debug)]
pub struct ThumbnailTileSpec {
    pub id: ElementId,
    pub debug_selector: Option<String>,
    pub width: Pixels,
    pub height: Pixels,
    pub radius: Pixels,
    pub aria_label: SharedString,
    pub fallback_label: SharedString,
    pub fallback_tone: ThumbnailFallbackTone,
    pub state: ThumbnailState,
}

#[derive(Clone, Debug)]
pub struct ThumbnailGridItem {
    pub path: PathBuf,
    pub display_name: SharedString,
    pub aria_label: SharedString,
    pub unavailable_label: SharedString,
    pub state: ThumbnailState,
}

type TileClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

fn tile_box<E: Styled + ParentElement + InteractiveElement + FluentBuilder>(
    el: E,
    (w, h, r): (Pixels, Pixels, Pixels),
    (bd, bg): (Rgba, Rgba),
    sel: Option<String>,
    body: AnyElement,
) -> E {
    el.w(w)
        .h(h)
        .flex_none()
        .rounded(r)
        .border_1()
        .border_color(bd)
        .bg(bg)
        .overflow_hidden()
        .child(body)
        .when_some(sel, |d, s| d.debug_selector(move || s))
}

/// Renders a rounded thumbnail tile (`Loading`/`Ready`/`Placeholder`/`Unavailable`).
/// Emits ZERO `Role::Button` when `on_click` is `None` or state is `Unavailable`.
#[must_use]
pub fn render_thumbnail_tile(
    spec: ThumbnailTileSpec,
    t: theme::ResolvedTheme,
    on_click: Option<TileClickHandler>,
) -> AnyElement {
    let show_cap = f32::from(spec.width) >= 96.0;
    let unavailable = spec.state.is_unavailable();
    let danger =
        unavailable && spec.fallback_tone == ThumbnailFallbackTone::Danger;
    let body = if let ThumbnailState::Ready(image) = spec.state {
        img(image)
            .size_full()
            .rounded((spec.radius - px(1.)).max(px(0.)))
            .object_fit(ObjectFit::Cover)
            .into_any_element()
    } else {
        let img_ic = theme::icons::jpg_file().size(px(16.));
        let (bg, pad, icon, cap) = match spec.state {
            ThumbnailState::Loading => (
                t.soft(),
                px(0.),
                img_ic.opacity(0.65).into_any_element(),
                None,
            ),
            ThumbnailState::Placeholder => (
                t.card(),
                px(6.),
                img_ic.into_any_element(),
                show_cap.then_some((spec.fallback_label, t.ink())),
            ),
            ThumbnailState::Unavailable | ThumbnailState::Ready(_) => {
                let (bg, fg) = if danger {
                    (t.danger_bg(), t.danger())
                } else {
                    (t.soft(), t.muted())
                };
                let ic = theme::icons::circle_alert()
                    .size(px(15.))
                    .text_color(fg)
                    .into_any_element();
                (
                    bg,
                    px(8.),
                    ic,
                    show_cap.then_some((spec.fallback_label, fg)),
                )
            }
        };
        div()
            .size_full()
            .px(pad)
            .bg(bg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.))
            .child(icon)
            .when_some(cap, |tile, (label, fg)| {
                tile.child(
                    div()
                        .w_full()
                        .text_center()
                        .font(theme::ui_font())
                        .text_size(t.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(label),
                )
            })
            .into_any_element()
    };

    let c = if danger {
        (t.danger().opacity(0.45), t.danger_bg())
    } else {
        (t.hairline(), t.soft())
    };
    let g = (spec.width, spec.height, spec.radius);
    let hover = t.focus_ring();
    match on_click.filter(|_| !unavailable) {
        Some(h) => tile_box(
            theme::interactive(spec.id, spec.aria_label, &t),
            g,
            c,
            spec.debug_selector,
            body,
        )
        .cursor_pointer()
        .hover(move |s| s.border_color(hover))
        .on_click(move |ev, w, cx| h(ev, w, cx))
        .into_any_element(),
        None => tile_box(div().id(spec.id), g, c, spec.debug_selector, body)
            .into_any_element(),
    }
}

/// Renders a responsive image thumbnail grid (`1` large or `2..=4` compact).
#[must_use]
pub fn render_thumbnail_grid(
    id_prefix: SharedString,
    items: Vec<ThumbnailGridItem>,
    t: theme::ResolvedTheme,
    on_preview: impl Fn(PathBuf, SharedString, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let (width, height, radius) = if items.len() == 1 {
        (px(220.), px(148.), t.radius_card())
    } else {
        (px(116.), px(88.), t.radius_control())
    };
    let on_preview = Rc::new(on_preview);
    let grid_sel = format!("{id_prefix}-grid");
    div()
        .id(SharedString::from(grid_sel.clone()))
        .debug_selector(move || grid_sel)
        .max_w(px(252.))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(6.))
        .children(items.into_iter().enumerate().map(|(idx, item)| {
            let (path, display_name, cb) =
                (item.path, item.display_name, Rc::clone(&on_preview));
            let fallback_label = if item.state.is_unavailable() {
                item.unavailable_label
            } else {
                display_name.clone()
            };
            let sel = format!("{id_prefix}-tile-{idx}");
            let spec = ThumbnailTileSpec {
                id: ElementId::Name(sel.clone().into()),
                debug_selector: Some(sel),
                width,
                height,
                radius,
                aria_label: item.aria_label,
                fallback_label,
                fallback_tone: ThumbnailFallbackTone::Calm,
                state: item.state,
            };
            render_thumbnail_tile(
                spec,
                t,
                Some(Box::new(move |_, w, cx| {
                    cb(path.clone(), display_name.clone(), w, cx);
                })),
            )
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, Role, Window};
    use gpui_kit::test::TestQueryExt as _;
    use image::{Frame, Rgba, RgbaImage};
    use std::cell::RefCell;
    use std::sync::Arc;

    struct Harness(
        theme::ResolvedTheme,
        Vec<ThumbnailGridItem>,
        Rc<RefCell<Vec<(PathBuf, SharedString)>>>,
    );
    impl Render for Harness {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let out = Rc::clone(&self.2);
            div().p(px(12.)).child(render_thumbnail_grid(
                "test-media".into(),
                self.1.clone(),
                self.0,
                move |p, name, _, _| out.borrow_mut().push((p, name)),
            ))
        }
    }

    #[gpui::test]
    fn grid_renders_single_large_vs_compact_multi_and_dispatches_click(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(gpui_kit::base::init);
        let item = |n: &str, state| ThumbnailGridItem {
            path: PathBuf::from(format!("/tmp/{n}")),
            display_name: n.to_owned().into(),
            aria_label: format!("Preview {n}").into(),
            unavailable_label: "File unavailable".into(),
            state,
        };
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let img = Arc::new(gpui::RenderImage::new(vec![Frame::new(
            RgbaImage::from_pixel(32, 32, Rgba([40, 120, 220, 255])),
        )]));
        let (view, vcx) = cx.add_window_view({
            let (out, im) = (Rc::clone(&clicked), img.clone());
            move |_, cx| {
                Harness(
                    theme::UiContext::new(
                        theme::ThemeOptions::default(),
                        false,
                        cx,
                    )
                    .snapshot(cx),
                    vec![item("hero.png", ThumbnailState::Ready(im))],
                    out,
                )
            }
        });
        vcx.update(|w, cx| w.draw(cx).clear(cx));
        let single_b = vcx.debug_bounds("test-media-tile-0").expect("single");
        assert!(f32::from(single_b.size.width) >= 210.0);
        vcx.simulate_click(single_b.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            clicked.borrow().as_slice(),
            &[(
                PathBuf::from("/tmp/hero.png"),
                SharedString::from("hero.png")
            )]
        );

        vcx.update(|w, cx| {
            view.update(cx, |v, cx| {
                v.1 = vec![
                    item("a.png", ThumbnailState::Ready(img.clone())),
                    item("vector.svg", ThumbnailState::Placeholder),
                    item("missing.png", ThumbnailState::Unavailable),
                ];
                cx.notify();
            });
            w.draw(cx).clear(cx);
            assert_eq!(w.find_all_by_role(Role::Button).len(), 2);
        });
        assert!(
            f32::from(
                vcx.debug_bounds("test-media-tile-0")
                    .expect("multi")
                    .size
                    .width
            ) < f32::from(single_b.size.width)
        );
    }
}
