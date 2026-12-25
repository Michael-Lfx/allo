//! Toolbar chrome whose label metrics live with the control.
use crate::{
    ControlSize, InteractiveDiv, MotionPolicy, ResolvedTheme, interactive,
    ui_font,
};
use gpui::{
    AnimationExt as _, AnyElement, App, Bounds, ClickEvent, Div, Element,
    ElementId, Entity, FontWeight, GlobalElementId, InspectorElementId,
    IntoElement, LayoutId, ParentElement, Pixels, Refineable as _, RenderOnce,
    Role, SharedString, SpringAnimation, StyleRefinement, Styled, Window, div,
    prelude::*, px,
};
use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

pub fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    let label = label.into();
    let metrics = theme.control_metrics();
    let selected_bg = theme.tab_selected_bg();
    let hover_bg = theme.hover_bg();
    let selected_ink = theme.tab_selected();
    let mut chip = interactive(id, label.clone(), theme)
        .role(Role::Tab)
        .aria_selected(selected)
        .h(theme.control_height(ControlSize::Medium))
        .px(px(12.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .font(ui_font())
        .text_size(metrics.size)
        .line_height(metrics.line_height)
        .font_weight(FontWeight::NORMAL)
        .whitespace_nowrap()
        .bg(if selected {
            selected_bg
        } else {
            theme.canvas().opacity(0.)
        })
        .text_color(if selected {
            selected_ink
        } else {
            theme.tab_idle()
        })
        .child(label);
    if !selected {
        chip = chip
            .hover(move |style| style.bg(hover_bg).text_color(selected_ink));
    }
    chip
}

/// Shared layout and accessibility semantics for page-level category tabs.
#[derive(IntoElement)]
#[must_use]
pub struct FilterTabs {
    id: ElementId,
    label: SharedString,
    children: Vec<gpui::AnyElement>,
    single_row: bool,
    style: StyleRefinement,
}

impl FilterTabs {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            children: Vec::new(),
            single_row: false,
            style: StyleRefinement::default(),
        }
    }

    /// Keeps every tab on one row at its natural width, so a host can wrap
    /// the tab list in a horizontal scroll area instead of growing taller.
    pub const fn single_row(mut self) -> Self {
        self.single_row = true;
        self
    }
}

impl Styled for FilterTabs {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for FilterTabs {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for FilterTabs {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tabs = div()
            .id(self.id)
            .role(Role::TabList)
            .aria_label(self.label)
            .flex()
            .items_center()
            .gap(px(4.));
        let mut tabs = if self.single_row {
            tabs.flex_none().children(self.children)
        } else {
            tabs.w_full().flex_wrap().children(self.children)
        };
        tabs.style().refine(&self.style);
        tabs
    }
}

impl std::fmt::Debug for FilterTabs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FilterTabs")
            .field("id", &self.id)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

pub fn icon_segment_group(theme: &ResolvedTheme) -> Div {
    div()
        .h(crate::top_bar_control_height(theme))
        .flex()
        .items_center()
        .p(px(2.))
        .bg(theme.chrome_track())
        .border_1()
        .border_color(theme.chrome_line())
        .rounded(theme.radius_tile())
}

pub fn icon_segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    selected: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = theme.hover_bg();
    let mut segment = interactive(id, label, theme)
        .h_full()
        .w(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(if selected {
            theme.selected_bg()
        } else {
            hover.opacity(0.)
        })
        .text_color(if selected {
            theme.selected_ink()
        } else {
            theme.toolbar_icon()
        })
        .when(selected, gpui::Styled::shadow_sm)
        .child(icon)
        .on_click(on_click);
    if !selected {
        segment = segment.hover(move |style| style.bg(hover));
    }
    crate::A11yElement::new(segment.into_element()).into_any_element()
}

type SegmentedClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Single option inside a sliding-pill [`SegmentedControl`].
#[must_use]
pub struct SegmentedOption {
    id: ElementId,
    label: SharedString,
    selected: bool,
    disabled: bool,
    on_click: Option<SegmentedClick>,
}

impl SegmentedOption {
    /// Creates an option with a stable [`ElementId`] and localized label.
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: false,
            disabled: false,
            on_click: None,
        }
    }

    /// Marks this option as the currently selected segment.
    pub const fn selected(mut self, value: bool) -> Self {
        self.selected = value;
        self
    }

    /// Marks this option as disabled (muted copy, non-interactive).
    pub const fn disabled(mut self, value: bool) -> Self {
        self.disabled = value;
        self
    }

    /// Attaches a click handler fired when an enabled option is clicked.
    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(handler));
        self
    }
}

impl std::fmt::Debug for SegmentedOption {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SegmentedOption")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("selected", &self.selected)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct PillRect {
    rel_x: f32,
    rel_y: f32,
    width: f32,
    height: f32,
}

#[derive(Debug, Default)]
struct SegmentedPillState {
    raw_tabs: HashMap<ElementId, Bounds<Pixels>>,
    tab_rects: HashMap<ElementId, PillRect>,
    last_drawn: Option<PillRect>,
}

fn segmented_pill_fill(theme: ResolvedTheme) -> gpui::Rgba {
    theme.selected_bg()
}

fn segmented_pill_border(theme: ResolvedTheme) -> gpui::Rgba {
    if theme.dark {
        theme.control_border()
    } else {
        theme.hairline()
    }
}

/// Compact `Small` (`28px`) segmented control with a critically damped
/// (`spring_crit()`) GPU sliding active pill.
///
/// Tracks track-relative `(tab.origin.x - track.origin.x, tab.size.width)` via
/// `PrepaintBounds` inside `window.use_keyed_state`, keeping the sliding pill
/// immune to page scroll and window resizing and snapping on frame 0 before
/// initial bounds exist so the pill never flies in from `x = 0`.
#[derive(IntoElement)]
#[must_use]
pub struct SegmentedControl {
    id: ElementId,
    theme: ResolvedTheme,
    policy: MotionPolicy,
    full_width: bool,
    underlined: bool,
    options: Vec<SegmentedOption>,
}

impl SegmentedControl {
    /// Creates a segmented control themed from `theme`.
    pub fn new(id: impl Into<ElementId>, theme: &ResolvedTheme) -> Self {
        Self {
            id: id.into(),
            theme: *theme,
            policy: theme.motion_policy(),
            full_width: false,
            underlined: false,
            options: Vec::new(),
        }
    }

    /// Use an ink underline on a bare track without changing tab geometry.
    pub const fn underlined(mut self) -> Self {
        self.underlined = true;
        self
    }

    /// Test-only override of the motion policy.
    #[cfg(test)]
    const fn motion_policy(mut self, policy: MotionPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Test-only stretch of the track across its parent container.
    #[cfg(test)]
    const fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Appends a single [`SegmentedOption`].
    pub fn option(mut self, option: SegmentedOption) -> Self {
        self.options.push(option);
        self
    }
}

impl std::fmt::Debug for SegmentedControl {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("SegmentedControl")
            .field("id", &self.id)
            .field("policy", &self.policy)
            .field("full_width", &self.full_width)
            .field("underlined", &self.underlined)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

struct SegmentedPillTrack {
    inner: AnyElement,
    state: Entity<SegmentedPillState>,
    selected_id: Option<ElementId>,
    expected_target: Option<PillRect>,
    animated_pos: Rc<Cell<Option<(f32, f32)>>>,
    animate: bool,
    underlined: bool,
    theme: ResolvedTheme,
}

impl Element for SegmentedPillTrack {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner.prepaint(window, cx);
        let selected_rect_changed = if let (Some(expected), Some(sel_id)) =
            (self.expected_target, self.selected_id.as_ref())
            && let Some(actual) = self.state.read(cx).tab_rects.get(sel_id)
        {
            (actual.rel_x - expected.rel_x).abs() > 0.5
                || (actual.width - expected.width).abs() > 0.5
        } else {
            false
        };
        if self.animate && !cx.reduce_motion() && selected_rect_changed {
            window.request_animation_frame();
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        _prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !self.underlined {
            window.paint_quad(gpui::quad(
                bounds,
                self.theme.radius_control(),
                gpui::Hsla::from(self.theme.soft()),
                px(1.),
                gpui::Hsla::from(self.theme.hairline()),
                gpui::BorderStyle::Solid,
            ));
        }

        let target_rect = self
            .selected_id
            .as_ref()
            .and_then(|id| self.state.read(cx).tab_rects.get(id).copied());
        if let Some(target) = target_rect {
            let use_immediate = !self.animate || cx.reduce_motion();
            let (pill_x, pill_w) = if use_immediate {
                (target.rel_x, target.width)
            } else if let Some((ax, aw)) = self.animated_pos.get() {
                (ax, aw)
            } else {
                (target.rel_x, target.width)
            };
            let drawn = PillRect {
                rel_x: pill_x,
                rel_y: target.rel_y,
                width: pill_w,
                height: target.height,
            };
            self.state.update(cx, |s, _| {
                s.last_drawn = Some(drawn);
            });
            if self.underlined && drawn.width > 0.5 {
                let line = Bounds::new(
                    gpui::point(
                        bounds.origin.x
                            + px(drawn.width.mul_add(0.25, drawn.rel_x)),
                        bounds.origin.y + bounds.size.height - px(2.),
                    ),
                    gpui::size(px(drawn.width * 0.5), px(2.)),
                );
                window.paint_quad(gpui::quad(
                    line,
                    px(1.),
                    gpui::Hsla::from(self.theme.selected_ink()),
                    px(0.),
                    gpui::Hsla::from(self.theme.hairline()),
                    gpui::BorderStyle::Solid,
                ));
            } else if drawn.width > 0.5 && drawn.height > 0.5 {
                let pill_bounds = Bounds::new(
                    gpui::point(
                        bounds.origin.x + px(drawn.rel_x),
                        bounds.origin.y + px(drawn.rel_y),
                    ),
                    gpui::size(px(drawn.width), px(drawn.height)),
                );
                let pill_radius = gpui::Corners::all(px(6.));
                let shadow_alpha = if self.theme.dark { 0.24 } else { 0.06 };
                let shadow = [gpui::BoxShadow {
                    color: gpui::rgb(0x000a_0a0a).opacity(shadow_alpha).into(),
                    offset: gpui::point(px(0.), px(1.)),
                    blur_radius: px(2.),
                    spread_radius: px(0.),
                    inset: false,
                }];
                window.paint_drop_shadows(pill_bounds, pill_radius, &shadow);
                window.paint_quad(gpui::quad(
                    pill_bounds,
                    pill_radius,
                    gpui::Hsla::from(segmented_pill_fill(self.theme)),
                    px(1.),
                    gpui::Hsla::from(segmented_pill_border(self.theme)),
                    gpui::BorderStyle::Solid,
                ));
            }
        } else {
            self.state.update(cx, |s, _| {
                s.last_drawn = None;
            });
        }

        self.inner.paint(window, cx);
    }
}

impl RenderOnce for SegmentedControl {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let state = window.use_keyed_state(
            (self.id.clone(), "segmented-pill-state"),
            cx,
            |_, _| SegmentedPillState::default(),
        );
        let selected_id = self
            .options
            .iter()
            .find(|opt| opt.selected)
            .map(|opt| opt.id.clone());

        let (target_rect, last_drawn) = {
            let read = state.read(cx);
            (
                selected_id
                    .as_ref()
                    .and_then(|id| read.tab_rects.get(id).copied()),
                read.last_drawn,
            )
        };
        let animate = crate::motion::travel_scale(self.policy) > 0.0
            && !cx.reduce_motion();
        let animated_pos: Rc<Cell<Option<(f32, f32)>>> =
            Rc::new(Cell::new(None));

        let mut track_div = div()
            .h(self.theme.control_height(ControlSize::Small))
            .p(px(2.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.hairline().opacity(0.))
            .flex()
            .items_center()
            .gap(px(2.));
        if self.full_width {
            track_div = track_div.w_full();
        } else {
            track_div = track_div.flex_none();
        }

        let seg_text = self.theme.helper_size();
        let seg_line_h = self.theme.control_line_height_for(ControlSize::Small);
        for opt in self.options {
            let opt_id = opt.id.clone();
            let opt_state = state.downgrade();
            let btn: AnyElement = if opt.disabled {
                let mut el = div()
                    .id(opt.id)
                    .h_full()
                    .px(px(8.))
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .font(ui_font())
                    .text_size(seg_text)
                    .line_height(seg_line_h)
                    .whitespace_nowrap()
                    .text_color(self.theme.muted().opacity(0.42))
                    .child(opt.label);
                if self.full_width {
                    el = el.flex_1().min_w_0().justify_center();
                }
                el.into_any_element()
            } else {
                let hover_ink = self.theme.selected_ink();
                let hover_bg = self.theme.hover_bg();
                let mut el =
                    interactive(opt.id, opt.label.clone(), &self.theme)
                        .h_full()
                        .px(px(8.))
                        .border_1()
                        .rounded(px(6.))
                        .flex()
                        .items_center()
                        .text_size(seg_text)
                        .line_height(seg_line_h)
                        .whitespace_nowrap()
                        .font_weight(if opt.selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if opt.selected {
                            self.theme.selected_ink()
                        } else {
                            self.theme.muted()
                        })
                        .when(!opt.selected && !self.underlined, move |el| {
                            el.hover(move |style| {
                                style.bg(hover_bg).text_color(hover_ink)
                            })
                        })
                        .child(opt.label)
                        .when_some(opt.on_click, |el, on_click| {
                            el.on_click(move |ev, window, cx| {
                                on_click(ev, window, cx);
                            })
                        });
                if self.full_width {
                    el = el.flex_1().min_w_0().justify_center();
                }
                if self.underlined {
                    crate::motion::navigation_hover(
                        opt_id.clone(),
                        el,
                        self.theme,
                        opt.selected,
                        self.policy,
                    )
                    .into_any_element()
                } else {
                    el.into_any_element()
                }
            };

            track_div = track_div.child(crate::PrepaintBounds::new(
                btn,
                move |bounds, cx| {
                    let _ = opt_state.update(cx, |s, _| {
                        s.raw_tabs.insert(opt_id.clone(), bounds);
                    });
                },
            ));
        }

        let track_state = state.downgrade();
        let measured_track =
            crate::PrepaintBounds::new(track_div, move |bounds, cx| {
                let _ = track_state.update(cx, |s, _| {
                    let track_x = f32::from(bounds.origin.x);
                    let track_y = f32::from(bounds.origin.y);
                    s.tab_rects.clear();
                    for (id, tab_bounds) in s.raw_tabs.drain() {
                        s.tab_rects.insert(
                            id,
                            PillRect {
                                rel_x: f32::from(tab_bounds.origin.x) - track_x,
                                rel_y: f32::from(tab_bounds.origin.y) - track_y,
                                width: f32::from(tab_bounds.size.width),
                                height: f32::from(tab_bounds.size.height),
                            },
                        );
                    }
                });
            });

        let track_el = SegmentedPillTrack {
            inner: measured_track.into_any_element(),
            state,
            selected_id,
            expected_target: target_rect,
            underlined: self.underlined,
            animated_pos: animated_pos.clone(),
            animate,
            theme: self.theme,
        };

        let spring_driver = if animate && let Some(target) = target_rect {
            // Stop scheduling frames once the underline is within a quarter pixel.
            let spring = || {
                if self.underlined {
                    SpringAnimation::new(crate::motion::spring_fast_crit())
                        .with_epsilon(0.25)
                } else {
                    SpringAnimation::new(crate::motion::spring_crit())
                }
            };
            let start = last_drawn.unwrap_or(target);
            let id_x = (self.id.clone(), "pill-x");
            let id_w = (self.id, "pill-w");
            let pos_for_x = animated_pos.clone();
            let pos_for_w = animated_pos;
            Some(
                div()
                    .w_0()
                    .h_0()
                    .overflow_hidden()
                    .child(div().w_0().h_0().with_spring(
                        id_x,
                        spring().to(target.rel_x).from(start.rel_x),
                        move |el, pill_x| {
                            let (_, cur_w) = pos_for_x
                                .get()
                                .unwrap_or((pill_x, start.width));
                            pos_for_x.set(Some((pill_x, cur_w)));
                            el
                        },
                    ))
                    .child(div().w_0().h_0().with_spring(
                        id_w,
                        spring().to(target.width).from(start.width),
                        move |el, pill_w| {
                            let (cur_x, _) = pos_for_w
                                .get()
                                .unwrap_or((start.rel_x, pill_w));
                            pos_for_w.set(Some((cur_x, pill_w)));
                            el
                        },
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        let mut outer = div().flex().flex_col();
        if self.full_width {
            outer = outer.w_full();
        } else {
            outer = outer.flex_none();
        }
        outer
            .when_some(spring_driver, ParentElement::child)
            .child(track_el)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};
    use gpui_kit::test::TestQueryExt as _;
    use std::time::Duration;

    struct SegmentedHarness {
        active: &'static str,
        container_width: Option<f32>,
        offset_x: f32,
        offset_y: f32,
        policy: MotionPolicy,
        dark: bool,
        underlined: bool,
        clicks: Rc<Cell<usize>>,
    }

    impl Render for SegmentedHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let theme = ResolvedTheme::resolve(
                crate::ThemeOptions::default(),
                self.dark,
            );
            let clicks = self.clicks.clone();
            let mut seg = SegmentedControl::new("seg-harness", &theme)
                .motion_policy(self.policy)
                .option(
                    SegmentedOption::new("seg-opt-day", "Day")
                        .selected(self.active == "day")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.active = "day";
                            clicks.set(clicks.get() + 1);
                            cx.notify();
                        })),
                )
                .option(
                    SegmentedOption::new("seg-opt-week", "Week")
                        .selected(self.active == "week")
                        .on_click(cx.listener({
                            let clicks = self.clicks.clone();
                            move |this, _, _, cx| {
                                this.active = "week";
                                clicks.set(clicks.get() + 1);
                                cx.notify();
                            }
                        })),
                )
                .option(
                    SegmentedOption::new("seg-opt-month", "Monthly Summary")
                        .selected(self.active == "month")
                        .on_click(cx.listener({
                            let clicks = self.clicks.clone();
                            move |this, _, _, cx| {
                                this.active = "month";
                                clicks.set(clicks.get() + 1);
                                cx.notify();
                            }
                        })),
                )
                .option(
                    SegmentedOption::new("seg-opt-locked", "Locked")
                        .disabled(true),
                );
            if self.underlined {
                seg = seg.underlined();
            }
            if self.container_width.is_some() {
                seg = seg.full_width();
            }

            let mut host = div()
                .debug_selector(|| "seg-track-host".to_owned())
                .child(seg);
            if let Some(w) = self.container_width {
                host = host.w(px(w));
            } else {
                host = host.flex_none();
            }

            div().w(px(800.)).h(px(300.)).child(
                div()
                    .pl(px(self.offset_x))
                    .pt(px(self.offset_y))
                    .flex()
                    .items_start()
                    .child(host),
            )
        }
    }

    fn active_pill_quad(window: &Window, theme: ResolvedTheme) -> gpui::Quad {
        let expected_bg = gpui::Hsla::from(segmented_pill_fill(theme));
        let scale = window.scale_factor();
        let quads = window.painted_quads();
        quads
            .into_iter()
            .find(|q| {
                let bg = q.background.as_solid();
                bg.is_some_and(|c| {
                    (c.h - expected_bg.h).abs() < 0.02
                        && (c.s - expected_bg.s).abs() < 0.02
                        && (c.l - expected_bg.l).abs() < 0.02
                        && (c.a - expected_bg.a).abs() < 0.02
                }) && q.bounds.size.width.0 / scale > 1.0
            })
            .expect("active segmented pill quad must be painted")
    }

    fn button_bounds(window: &Window, label: &str) -> Bounds<Pixels> {
        window.find_by_label(label).bounds()
    }

    #[gpui::test]
    fn navigation_hover_grows_and_retracts_without_moving_the_label(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| SegmentedHarness {
            active: "day",
            container_width: None,
            offset_x: 24.,
            offset_y: 8.,
            policy: MotionPolicy::Full,
            dark: false,
            underlined: true,
            clicks: Rc::new(Cell::new(0)),
        });
        let original = cx.update(|window, _| button_bounds(window, "Week"));
        cx.simulate_mouse_move(
            original.center(),
            None,
            gpui::Modifiers::default(),
        );
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor().advance_clock(Duration::from_millis(48));
        cx.update(Window::simulate_next_frame);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let first = cx
            .debug_bounds("navigation-hover-line")
            .expect("line during hover");
        for _ in 0..32 {
            cx.executor().advance_clock(Duration::from_millis(24));
            cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        let last = cx
            .debug_bounds("navigation-hover-line")
            .expect("line at rest");
        assert!(
            first.size.width > px(0.) && first.size.width < last.size.width
        );
        assert_eq!(
            cx.update(|window, _| button_bounds(window, "Week")),
            original
        );
        cx.simulate_mouse_move(
            gpui::point(px(1.), px(1.)),
            None,
            gpui::Modifiers::default(),
        );
        for _ in 0..40 {
            cx.executor().advance_clock(Duration::from_millis(24));
            cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(cx.debug_bounds("navigation-hover-line").is_none());
    }

    #[gpui::test]
    fn underline_glides_and_retargets_without_a_long_tail(
        cx: &mut TestAppContext,
    ) {
        let (_, cx) = cx.add_window_view(|_, _| SegmentedHarness {
            active: "day",
            container_width: None,
            offset_x: 24.,
            offset_y: 8.,
            policy: MotionPolicy::Full,
            dark: false,
            underlined: true,
            clicks: Rc::new(Cell::new(0)),
        });
        let theme =
            ResolvedTheme::resolve(crate::ThemeOptions::default(), false);
        let ink = gpui::Hsla::from(theme.selected_ink());
        let line_center = |window: &Window| {
            let scale = window.scale_factor();
            let line = window
                .painted_quads()
                .into_iter()
                .find(|q| {
                    q.background.as_solid() == Some(ink)
                        && (q.bounds.size.height.0 / scale - 2.).abs() < 0.5
                })
                .expect("active underline");
            line.bounds
                .size
                .width
                .0
                .mul_add(0.5, line.bounds.origin.x.0)
                / scale
        };
        let (day, month) = cx.update(|window, _| {
            (
                button_bounds(window, "Day").center(),
                button_bounds(window, "Monthly Summary").center(),
            )
        });
        cx.simulate_click(month, gpui::Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut frame = || {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                line_center(window)
            })
        };
        let first = frame();
        let mid = frame();
        let start = f32::from(day.x);
        let end = f32::from(month.x);
        assert!(start < first && first < mid && mid < end);
        assert!(mid > (end - start).mul_add(0.3, start), "slow start: {mid}");
        cx.simulate_click(day, gpui::Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!((line_center(window) - mid).abs() < 1.);
        });
        for _ in 0..12 {
            cx.executor().advance_clock(Duration::from_millis(16));
            cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        assert!(
            (cx.update(|window, _| line_center(window)) - start).abs() < 1.
        );
    }

    #[gpui::test]
    fn underlined_navigation_keeps_hit_bounds_in_both_themes(
        cx: &mut TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|_, _| SegmentedHarness {
            active: "week",
            container_width: None,
            offset_x: 24.,
            offset_y: 8.,
            policy: MotionPolicy::Reduced,
            dark: false,
            underlined: false,
            clicks: Rc::new(Cell::new(0)),
        });
        let original = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            button_bounds(window, "Week")
        });
        for dark in [false, true] {
            view.update(cx, |v, cx| {
                v.underlined = true;
                v.dark = dark;
                cx.notify();
            });
            cx.update(|window, cx| {
                window.draw(cx).clear(cx);
                assert_eq!(button_bounds(window, "Week"), original);
                let scale = window.scale_factor();
                let theme = ResolvedTheme::resolve(
                    crate::ThemeOptions::default(),
                    dark,
                );
                let ink = gpui::Hsla::from(theme.selected_ink());
                let expected_width = f32::from(original.size.width) * 0.5;
                let expected_center =
                    f32::from(original.origin.x) + expected_width;
                assert!(window.painted_quads().into_iter().any(|q| {
                    let width = q.bounds.size.width.0 / scale;
                    let center =
                        width.mul_add(0.5, q.bounds.origin.x.0 / scale);
                    q.background.as_solid() == Some(ink)
                        && (q.bounds.size.height.0 / scale - 2.).abs() < 0.5
                        && (width - expected_width).abs() < 1.
                        && (center - expected_center).abs() < 1.
                }));
            });
        }
    }

    #[gpui::test]
    fn segmented_control_tab_switch_animates_smoothly_and_settles(
        cx: &mut TestAppContext,
    ) {
        let clicks = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view({
            let clicks = clicks.clone();
            move |_, _| SegmentedHarness {
                active: "day",
                container_width: None,
                offset_x: 0.0,
                offset_y: 0.0,
                policy: MotionPolicy::Full,
                dark: false,
                underlined: false,
                clicks,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            cx.update(Window::simulate_next_frame),
            0,
            "initial mount must snap without flying from x=0"
        );

        let theme =
            ResolvedTheme::resolve(crate::ThemeOptions::default(), false);
        let (day_x, month_x) = cx.update(|window, _| {
            let track = window.painted_quads();
            assert!(!track.is_empty());
            let day = button_bounds(window, "Day");
            let month = button_bounds(window, "Monthly Summary");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            let px_x = pill.bounds.origin.x.0 / scale;
            let pw = pill.bounds.size.width.0 / scale;
            assert!((px_x - f32::from(day.origin.x)).abs() < 0.5);
            assert!((pw - f32::from(day.size.width)).abs() < 0.5);
            // Track height 28px == button height + 6px (p(2) + border(1)).
            assert!(
                (f32::from(day.size.height) + 6.0
                    - f32::from(theme.control_height(ControlSize::Small)))
                .abs()
                    < 0.5
            );
            (f32::from(day.origin.x), f32::from(month.origin.x))
        });

        // Click "Monthly Summary" and verify smooth spring motion and settlement.
        let month_center = cx.update(|window, _| {
            button_bounds(window, "Monthly Summary").center()
        });
        cx.simulate_click(month_center, gpui::Modifiers::default());
        assert_eq!(clicks.get(), 1);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.executor().advance_clock(Duration::from_millis(32));
        let cb = cx.update(Window::simulate_next_frame);
        assert!(cb > 0, "tab switch must schedule spring frames");
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let mid_x = cx.update(|window, _| {
            let pill = active_pill_quad(window, theme);
            pill.bounds.origin.x.0 / window.scale_factor()
        });
        assert!(
            mid_x > day_x + 0.5 && mid_x < month_x - 0.5,
            "mid-flight pill must sit strictly between Day ({day_x}) and Monthly Summary ({month_x}): got {mid_x}"
        );

        let mut settled = false;
        for _ in 0..80 {
            cx.executor().advance_clock(Duration::from_millis(24));
            let next_cb = cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if next_cb == 0 {
                settled = true;
                break;
            }
        }
        assert!(settled, "segmented pill spring must settle to 0 callbacks");

        cx.update(|window, _| {
            let month = button_bounds(window, "Monthly Summary");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            let px_x = pill.bounds.origin.x.0 / scale;
            let pw = pill.bounds.size.width.0 / scale;
            assert!((px_x - f32::from(month.origin.x)).abs() < 0.5);
            assert!((pw - f32::from(month.size.width)).abs() < 0.5);
        });

        // Mid-flight reversal: switch month -> day, then immediately to week.
        view.update(cx, |v, cx| {
            v.active = "day";
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.executor().advance_clock(Duration::from_millis(32));
        assert!(cx.update(Window::simulate_next_frame) > 0);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        view.update(cx, |v, cx| {
            v.active = "week";
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut reversed_settled = false;
        for _ in 0..80 {
            cx.executor().advance_clock(Duration::from_millis(24));
            let next_cb = cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if next_cb == 0 {
                reversed_settled = true;
                break;
            }
        }
        assert!(reversed_settled);
        cx.update(|window, _| {
            let week = button_bounds(window, "Week");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            assert!(
                (pill.bounds.origin.x.0 / scale - f32::from(week.origin.x))
                    .abs()
                    < 0.5
            );
            assert!(
                (pill.bounds.size.width.0 / scale - f32::from(week.size.width))
                    .abs()
                    < 0.5
            );
        });
    }

    #[gpui::test]
    fn segmented_control_tracks_relative_bounds_across_resize_and_scroll_offset(
        cx: &mut TestAppContext,
    ) {
        let clicks = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view({
            move |_, _| SegmentedHarness {
                active: "day",
                container_width: Some(320.0),
                offset_x: 12.0,
                offset_y: 10.0,
                policy: MotionPolicy::Full,
                dark: true,
                underlined: false,
                clicks,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let theme =
            ResolvedTheme::resolve(crate::ThemeOptions::default(), true);

        // Resize container wider AND switch tab simultaneously.
        view.update(cx, |v, cx| {
            v.container_width = Some(540.0);
            v.active = "month";
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let mut settled = false;
        for _ in 0..90 {
            cx.executor().advance_clock(Duration::from_millis(24));
            let cb = cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if cb == 0 {
                settled = true;
                break;
            }
        }
        assert!(settled);

        let track_origin_x = f32::from(
            cx.debug_bounds("seg-track-host")
                .expect("track host")
                .origin
                .x,
        );
        cx.update(|window, _| {
            let month = button_bounds(window, "Monthly Summary");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            let pill_rel_x = pill.bounds.origin.x.0 / scale - track_origin_x;
            let pill_w = pill.bounds.size.width.0 / scale;
            let btn_rel_x = f32::from(month.origin.x) - track_origin_x;
            let btn_w = f32::from(month.size.width);
            assert!(
                (pill_rel_x - btn_rel_x).abs() < 0.5,
                "pill rel_x ({pill_rel_x}) != target rel_x ({btn_rel_x})"
            );
            assert!(
                (pill_w - btn_w).abs() < 0.5,
                "pill width ({pill_w}) != target width ({btn_w})"
            );
        });

        // Resize container narrower WITHOUT switching active tab: pill must follow.
        view.update(cx, |v, cx| {
            v.container_width = Some(360.0);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mut resize_settled = false;
        for _ in 0..90 {
            cx.executor().advance_clock(Duration::from_millis(24));
            let cb = cx.update(Window::simulate_next_frame);
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if cb == 0 {
                resize_settled = true;
                break;
            }
        }
        assert!(resize_settled);

        // Shift parent offset (simulating page scroll) without switching tabs:
        // relative (x, width) remains locked to target button with 0 drift.
        view.update(cx, |v, cx| {
            v.offset_x = 84.0;
            v.offset_y = 48.0;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.update(Window::simulate_next_frame), 0);

        let scrolled_track_x = f32::from(
            cx.debug_bounds("seg-track-host")
                .expect("scrolled track host")
                .origin
                .x,
        );
        cx.update(|window, _| {
            let month = button_bounds(window, "Monthly Summary");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            let pill_rel_x = pill.bounds.origin.x.0 / scale - scrolled_track_x;
            let pill_w = pill.bounds.size.width.0 / scale;
            let btn_rel_x = f32::from(month.origin.x) - scrolled_track_x;
            let btn_w = f32::from(month.size.width);
            assert!((pill_rel_x - btn_rel_x).abs() < 0.5);
            assert!((pill_w - btn_w).abs() < 0.5);
        });
    }

    #[gpui::test]
    fn segmented_control_reduced_motion_snaps_immediately_with_zero_callbacks(
        cx: &mut TestAppContext,
    ) {
        let clicks = Rc::new(Cell::new(0));
        let (view, cx) = cx.add_window_view({
            move |_, _| SegmentedHarness {
                active: "day",
                container_width: Some(360.0),
                offset_x: 0.0,
                offset_y: 0.0,
                policy: MotionPolicy::Reduced,
                dark: false,
                underlined: false,
                clicks,
            }
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.update(Window::simulate_next_frame), 0);

        let theme =
            ResolvedTheme::resolve(crate::ThemeOptions::default(), false);
        view.update(cx, |v, cx| {
            v.active = "month";
            v.container_width = Some(520.0);
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(
            cx.update(Window::simulate_next_frame),
            0,
            "MotionPolicy::Reduced must snap without scheduling frames"
        );
        cx.update(|window, _| {
            let month = button_bounds(window, "Monthly Summary");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            assert!(
                (pill.bounds.origin.x.0 / scale - f32::from(month.origin.x))
                    .abs()
                    < 0.5
            );
            assert!(
                (pill.bounds.size.width.0 / scale
                    - f32::from(month.size.width))
                .abs()
                    < 0.5
            );
        });

        // Also verify global cx.set_reduce_motion(true) snaps Full policy in 1 frame.
        cx.update(|_, cx| cx.set_reduce_motion(true));
        view.update(cx, |v, cx| {
            v.policy = MotionPolicy::Full;
            v.active = "week";
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert_eq!(cx.update(Window::simulate_next_frame), 0);
        cx.update(|window, _| {
            let week = button_bounds(window, "Week");
            let pill = active_pill_quad(window, theme);
            let scale = window.scale_factor();
            assert!(
                (pill.bounds.origin.x.0 / scale - f32::from(week.origin.x))
                    .abs()
                    < 0.5
            );
            assert!(
                (pill.bounds.size.width.0 / scale - f32::from(week.size.width))
                    .abs()
                    < 0.5
            );
            assert_ne!(
                window.find_by_label("Week").role(),
                Some(Role::MenuItemRadio)
            );
        });
    }
}
