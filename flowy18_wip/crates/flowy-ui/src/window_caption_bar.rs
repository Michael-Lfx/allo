//! Platform-adaptive custom `30px` window caption bar for Windows and Linux CSD.

use crate::{ResolvedTheme, TextRole, h_divider, icons, interactive, ui_font};
use gpui::{
    AnyElement, App, Decorations, Div, ElementId, FontWeight, IntoElement,
    ParentElement, SharedString, Stateful, Styled, Window, WindowControlArea,
    WindowControls, div, prelude::*, px,
};

/// Canonical height for the custom window caption bar on Windows and Linux CSD.
pub const WINDOW_CAPTION_HEIGHT: f32 = 30.0;

/// Horizontal clearance reserved on macOS for native traffic lights at `(14, 16)`.
pub const MACOS_TRAFFIC_LIGHT_INSET: f32 = 76.0;

const CAPTION_BUTTON_WIDTH: f32 = 42.0;

type CloseHandler = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Decides whether the application should paint [`WindowCaptionBar`].
///
/// - macOS uses native traffic lights embedded directly inside the `44px` top bar.
/// - Windows hides the Win32 caption (`appears_transparent = true`) and renders
///   this custom warm-ink `30px` bar wired to Win32 hit-test control areas.
/// - Linux renders the bar only when the compositor grants client-side decorations
///   (`Decorations::Client`), avoiding duplicate bars on SSD window managers.
#[must_use]
pub const fn should_render_custom_caption_bar(
    is_macos: bool,
    is_windows: bool,
    decorations: Decorations,
) -> bool {
    if is_macos {
        return false;
    }
    if is_windows {
        return true;
    }
    matches!(decorations, Decorations::Client { .. })
}

/// Localized labels for [`WindowCaptionBar`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowCaptionLabels {
    pub title: SharedString,
    pub minimize: SharedString,
    pub maximize: SharedString,
    pub restore: SharedString,
    pub close: SharedString,
}

/// Compact `30px` warm-ink caption strip with brand mark, optional menu bar,
/// drag spacer, and platform-aware Minimize / Maximize / Close controls.
#[must_use]
pub struct WindowCaptionBar {
    id: ElementId,
    labels: WindowCaptionLabels,
    brand_mark: Option<AnyElement>,
    menu_bar: Option<AnyElement>,
    on_close: Option<CloseHandler>,
}

impl WindowCaptionBar {
    pub fn new(id: impl Into<ElementId>, labels: WindowCaptionLabels) -> Self {
        Self {
            id: id.into(),
            labels,
            brand_mark: None,
            menu_bar: None,
            on_close: None,
        }
    }

    pub fn brand_mark(mut self, mark: impl IntoElement) -> Self {
        self.brand_mark = Some(mark.into_any_element());
        self
    }

    pub fn menu_bar(mut self, menu: impl IntoElement) -> Self {
        self.menu_bar = Some(menu.into_any_element());
        self
    }

    pub fn on_close(
        mut self,
        handler: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some(Box::new(handler));
        self
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::needless_pass_by_ref_mut)
    )]
    #[must_use]
    pub fn render(
        self,
        window: &mut Window,
        cx: &mut App,
        theme: &ResolvedTheme,
    ) -> Stateful<Div> {
        let controls = window.window_controls();
        let maximized = window.is_maximized();
        self.render_with_controls(window, cx, controls, maximized, *theme)
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(clippy::needless_pass_by_ref_mut)
    )]
    fn render_with_controls(
        self,
        window: &mut Window,
        cx: &mut App,
        controls: WindowControls,
        maximized: bool,
        theme: ResolvedTheme,
    ) -> Stateful<Div> {
        let bar_id = self.id;
        let caption = theme.text_metrics(TextRole::Caption);

        let brand_mark_slot = self.brand_mark.map(|mark| {
            div()
                .size(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .child(mark)
        });

        let (left_menu, drag_content) = if let Some(menu) = self.menu_bar {
            let mark_lead = brand_mark_slot.map(|slot| {
                div()
                    .pl(px(10.))
                    .pr(px(6.))
                    .h_full()
                    .flex_none()
                    .flex()
                    .items_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(slot)
            });
            let menu_wrap = div()
                .when(mark_lead.is_none(), |d| d.pl(px(10.)))
                .pr(px(8.))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .occlude()
                .child(menu);
            let lead = div()
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .children(mark_lead)
                .child(menu_wrap);
            (Some(lead), None)
        } else {
            let title_el = div()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font(ui_font())
                .text_size(caption.size)
                .line_height(caption.line_height)
                .font_weight(FontWeight::NORMAL)
                .text_color(theme.muted())
                .child(self.labels.title)
                .debug_selector(|| "window-caption-title".to_owned());
            let brand = div()
                .pl(px(10.))
                .pr(px(8.))
                .h_full()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .children(brand_mark_slot)
                .child(title_el);
            (None, Some(brand))
        };

        let drag = div()
            .id((bar_id.clone(), "drag"))
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .window_control_area(WindowControlArea::Drag)
            .children(drag_content)
            .child(div().flex_1().h_full());
        #[cfg(test)]
        let drag = drag.debug_selector(|| "window-caption-drag".to_owned());

        // On Windows, `WindowControlArea::Drag` maps to `HTCAPTION`, so letting
        // double-click fall through to `DefWindowProcW` toggles maximize/restore
        // cleanly (whereas `zoom_window()` on Windows only maximizes one-way).
        // On Linux CSD, defer `start_window_move()` to `on_mouse_move` while a
        // click-1 press is armed so double-click can still fire `zoom_window()`.
        #[cfg(target_os = "linux")]
        let drag = {
            let should_move = window.use_keyed_state(
                (bar_id.clone(), "drag-armed"),
                cx,
                |_, _| false,
            );
            drag.on_mouse_down_out(window.listener_for(
                &should_move,
                |armed, _, _, _| {
                    *armed = false;
                },
            ))
            .on_mouse_down(
                gpui::MouseButton::Left,
                window.listener_for(
                    &should_move,
                    |armed, event: &gpui::MouseDownEvent, window, _| {
                        if event.click_count == 2 {
                            *armed = false;
                            window.zoom_window();
                        } else {
                            *armed = event.click_count == 1
                                && !window.default_prevented();
                        }
                    },
                ),
            )
            .on_mouse_up(
                gpui::MouseButton::Left,
                window.listener_for(&should_move, |armed, _, _, _| {
                    *armed = false;
                }),
            )
            .on_mouse_move(window.listener_for(
                &should_move,
                |armed, event: &gpui::MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(gpui::MouseButton::Left) {
                        *armed = false;
                        return;
                    }
                    if *armed {
                        *armed = false;
                        cx.stop_active_drag(window);
                        window.start_window_move();
                    }
                },
            ))
            .when(controls.window_menu, |el| {
                el.on_mouse_down(
                    gpui::MouseButton::Right,
                    |event, window, _cx| {
                        window.show_window_menu(event.position);
                    },
                )
            })
        };
        #[cfg(all(not(target_os = "windows"), not(target_os = "linux")))]
        let drag = drag.on_mouse_down(
            gpui::MouseButton::Left,
            |event, window, _cx| {
                if event.click_count == 2 {
                    window.titlebar_double_click();
                }
            },
        );
        #[cfg(not(target_os = "linux"))]
        let _ = (controls.window_menu, window, cx);

        let hover_bg = theme.dock_hover();
        let hover_ink = theme.ink();
        let close_hover_bg = theme.notification_badge_bg();
        let close_hover_fg = theme.notification_badge_fg();

        let caption_btn = |id: ElementId,
                           label: SharedString,
                           icon: icons::Icon,
                           area: WindowControlArea| {
            interactive(id, label, &theme)
                .w(px(CAPTION_BUTTON_WIDTH))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(theme.muted())
                .window_control_area(area)
                .child(icon)
        };

        let mut buttons = div()
            .h_full()
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .occlude();

        if controls.minimize {
            let min_btn = caption_btn(
                (bar_id.clone(), "minimize").into(),
                self.labels.minimize,
                icons::minus().size(px(12.)),
                WindowControlArea::Min,
            )
            .hover(move |style| style.bg(hover_bg).text_color(hover_ink))
            .on_click(|_, window, cx| {
                cx.stop_propagation();
                window.minimize_window();
            });
            #[cfg(test)]
            let min_btn =
                min_btn.debug_selector(|| "window-caption-minimize".to_owned());
            buttons = buttons.child(min_btn);
        }

        if controls.maximize {
            let (label, icon) = if maximized {
                (self.labels.restore, icons::copy().size(px(11.)))
            } else {
                (self.labels.maximize, icons::maximize().size(px(11.)))
            };
            let max_btn = caption_btn(
                (bar_id.clone(), "maximize").into(),
                label,
                icon,
                WindowControlArea::Max,
            )
            .hover(move |style| style.bg(hover_bg).text_color(hover_ink));
            // On Windows, `HTMAXBUTTON` preserves Win11 Snap Layouts hover flyout
            // and native maximize/restore toggle (`SW_MAXIMIZE` <-> `SW_NORMAL`).
            #[cfg(not(target_os = "windows"))]
            let max_btn = max_btn.on_click(|_, window, cx| {
                cx.stop_propagation();
                window.zoom_window();
            });
            #[cfg(test)]
            let max_btn =
                max_btn.debug_selector(|| "window-caption-maximize".to_owned());
            buttons = buttons.child(max_btn);
        }

        let on_close = self.on_close;
        let close_btn = caption_btn(
            (bar_id.clone(), "close").into(),
            self.labels.close,
            icons::x().size(px(12.)),
            WindowControlArea::Close,
        )
        .hover(move |style| style.bg(close_hover_bg).text_color(close_hover_fg))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            if let Some(on_close) = &on_close {
                on_close(window, cx);
            }
        });
        #[cfg(test)]
        let close_btn =
            close_btn.debug_selector(|| "window-caption-close".to_owned());
        buttons = buttons.child(close_btn);

        div()
            .id(bar_id)
            .w_full()
            .h(px(WINDOW_CAPTION_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(theme.canvas())
            .text_color(theme.ink())
            .font(ui_font())
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_row()
                    .items_center()
                    .children(left_menu)
                    .child(drag)
                    .child(buttons),
            )
            .child(h_divider(&theme))
    }
}

impl std::fmt::Debug for WindowCaptionBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowCaptionBar")
            .field("id", &self.id)
            .field("labels", &self.labels)
            .field("has_brand_mark", &self.brand_mark.is_some())
            .field("has_menu_bar", &self.menu_bar.is_some())
            .field("has_on_close", &self.on_close.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Modifiers, Render, TestAppContext, Tiling};
    use gpui_kit::test::TestQueryExt as _;
    use std::cell::Cell;
    use std::rc::Rc;

    fn test_labels() -> WindowCaptionLabels {
        WindowCaptionLabels {
            title: "Flowy".into(),
            minimize: "Minimize".into(),
            maximize: "Maximize".into(),
            restore: "Restore".into(),
            close: "Close window".into(),
        }
    }

    #[test]
    fn custom_caption_bar_decision_matches_os_and_decorations_truth_table() {
        let tiled = Tiling {
            top: false,
            left: false,
            bottom: false,
            right: false,
        };
        assert!(!should_render_custom_caption_bar(
            true,
            false,
            Decorations::Server
        ));
        assert!(!should_render_custom_caption_bar(
            true,
            false,
            Decorations::Client { tiling: tiled }
        ));
        assert!(should_render_custom_caption_bar(
            false,
            true,
            Decorations::Server
        ));
        assert!(should_render_custom_caption_bar(
            false,
            true,
            Decorations::Client { tiling: tiled }
        ));
        assert!(should_render_custom_caption_bar(
            false,
            false,
            Decorations::Client { tiling: tiled }
        ));
        assert!(!should_render_custom_caption_bar(
            false,
            false,
            Decorations::Server
        ));
    }

    #[gpui::test]
    fn caption_bar_is_30px_and_respects_window_controls_and_close_callback(
        cx: &mut TestAppContext,
    ) {
        struct CaptionHarness {
            theme: ResolvedTheme,
            controls: Option<WindowControls>,
            maximized: bool,
            closed: Rc<Cell<usize>>,
        }

        impl Render for CaptionHarness {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let closed = Rc::clone(&self.closed);
                let bar =
                    WindowCaptionBar::new("test-caption-bar", test_labels())
                        .on_close(move |_, _| {
                            closed.set(closed.get() + 1);
                        });
                let rendered = match self.controls {
                    Some(controls) => bar.render_with_controls(
                        window,
                        cx,
                        controls,
                        self.maximized,
                        self.theme,
                    ),
                    None => bar.render(window, cx, &self.theme),
                }
                .debug_selector(|| "test-caption-bar".to_owned());
                div().w(px(600.)).h(px(120.)).child(rendered)
            }
        }

        // Default WindowControls from TestWindow (min=true, max=true): renders all 3 buttons at 30px height.
        let closed = Rc::new(Cell::new(0));
        let (view, vcx) = cx.add_window_view(|_, _| CaptionHarness {
            theme: ResolvedTheme::default(),
            controls: None,
            maximized: false,
            closed: Rc::clone(&closed),
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let bar_bounds = vcx
            .debug_bounds("test-caption-bar")
            .expect("caption bar paints");
        assert_eq!(bar_bounds.size.height, px(WINDOW_CAPTION_HEIGHT));
        assert_eq!(bar_bounds.size.height, px(30.0));
        assert!(vcx.debug_bounds("window-caption-minimize").is_some());
        assert!(vcx.debug_bounds("window-caption-maximize").is_some());
        let close_bounds = vcx
            .debug_bounds("window-caption-close")
            .expect("close button paints");
        assert_eq!(close_bounds.size.width, px(CAPTION_BUTTON_WIDTH));
        assert!(close_bounds.bottom() <= bar_bounds.bottom());

        vcx.simulate_click(close_bounds.center(), Modifiers::none());
        assert_eq!(closed.get(), 1);

        // Maximized state switches accessible label from Maximize to Restore.
        view.update(vcx, |this, cx| {
            this.controls = Some(WindowControls::default());
            this.maximized = true;
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        vcx.update(|window, _| {
            assert_eq!(
                window
                    .find_all_by_label("Restore")
                    .iter()
                    .filter(|n| n.visible())
                    .count(),
                1
            );
            assert!(window.find_all_by_label("Maximize").is_empty());
        });

        // WindowControls { minimize: false, maximize: false, .. }: hides min/max, keeps close.
        view.update(vcx, |this, cx| {
            this.controls = Some(WindowControls {
                fullscreen: false,
                maximize: false,
                minimize: false,
                window_menu: false,
            });
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("window-caption-minimize").is_none());
        assert!(vcx.debug_bounds("window-caption-maximize").is_none());
        let close_only_bounds = vcx
            .debug_bounds("window-caption-close")
            .expect("close button remains visible");
        vcx.simulate_click(close_only_bounds.center(), Modifiers::none());
        assert_eq!(closed.get(), 2);
    }

    #[gpui::test]
    fn caption_bar_with_menu_bar_omits_title_and_separates_occluded_triggers(
        cx: &mut TestAppContext,
    ) {
        struct MenuHarness {
            theme: ResolvedTheme,
            with_menu: bool,
            clicks: Rc<Cell<usize>>,
        }

        impl Render for MenuHarness {
            fn render(
                &mut self,
                window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let mut bar =
                    WindowCaptionBar::new("test-menu-caption", test_labels());
                if self.with_menu {
                    let clicks = Rc::clone(&self.clicks);
                    bar = bar.menu_bar(
                        interactive("test-menu-trigger", "File", &self.theme)
                            .h(px(22.))
                            .px(px(8.))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                clicks.set(clicks.get() + 1);
                            })
                            .debug_selector(|| "test-menu-trigger".to_owned()),
                    );
                }
                div().w(px(600.)).h(px(120.)).child(
                    bar.render(window, cx, &self.theme)
                        .debug_selector(|| "test-menu-caption".to_owned()),
                )
            }
        }

        let clicks = Rc::new(Cell::new(0));
        let (view, vcx) = cx.add_window_view(|_, _| MenuHarness {
            theme: ResolvedTheme::default(),
            with_menu: false,
            clicks: Rc::clone(&clicks),
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(vcx.debug_bounds("window-caption-title").is_some());
        assert!(vcx.debug_bounds("test-menu-trigger").is_none());

        view.update(vcx, |this, cx| {
            this.with_menu = true;
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let bar_bounds = vcx
            .debug_bounds("test-menu-caption")
            .expect("caption bar paints");
        assert_eq!(bar_bounds.size.height, px(WINDOW_CAPTION_HEIGHT));
        assert!(vcx.debug_bounds("window-caption-title").is_none());

        let trigger_bounds = vcx
            .debug_bounds("test-menu-trigger")
            .expect("menu trigger paints");
        let drag_bounds = vcx
            .debug_bounds("window-caption-drag")
            .expect("drag spacer paints");
        assert!(trigger_bounds.right() <= drag_bounds.left());

        vcx.simulate_click(trigger_bounds.center(), Modifiers::none());
        assert_eq!(clicks.get(), 1);
    }
}
