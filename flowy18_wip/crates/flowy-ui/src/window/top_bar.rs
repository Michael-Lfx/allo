//! Unified 44px top-bar chrome, tab strips, badges, and shell navigation controls.

use crate::{
    ControlVariant, Density, IconButton, ResolvedTheme, TextRole, UiContext,
    anchor_trigger, h_divider, icons, interactive, scroll_area, ui_font,
};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement,
    ParentElement, Pixels, Role, ScrollHandle, SharedString, Stateful, Styled,
    Window, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

/// Canonical height for every top-bar surface across dock, canvas, and drawers.
pub const TOP_BAR_HEIGHT: f32 = 44.0;

const TOP_BAR_CONTROL_CEILING: f32 = 32.0;

type ClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Returns the control height for items placed inside a [`TopBar`].
///
/// Scales gently with [`Density`] (`Compact = 28px`, `Regular = 30px`,
/// `Comfortable = 32px`) and clamps to a `32px` ceiling so a `44px` single-row
/// top bar never clips at any density or user font size (`12..=16px`).
#[must_use]
pub fn top_bar_control_height(theme: &ResolvedTheme) -> Pixels {
    let base = match theme.options.density {
        Density::Compact => 28.0,
        Density::Regular => 30.0,
        Density::Comfortable => TOP_BAR_CONTROL_CEILING,
    };
    let font_bump = f32::from(theme.options.font_size.saturating_sub(14)) * 2.0;
    px((base + font_bump).min(TOP_BAR_CONTROL_CEILING))
}

/// Semantic backdrop surface for a [`TopBar`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TopBarSurface {
    #[default]
    Canvas,
    Dock,
    Card,
}

impl TopBarSurface {
    fn background(self, theme: ResolvedTheme) -> gpui::Rgba {
        match self {
            Self::Canvas => theme.canvas(),
            Self::Dock => theme.dock(),
            Self::Card => theme.card(),
        }
    }
}

/// Fixed-height (`44px`) single-row top bar with leading, center, and trailing
/// slots plus an optional bottom `1px` hairline divider.
#[must_use]
pub struct TopBar {
    id: ElementId,
    surface: TopBarSurface,
    bottom_divider: bool,
    leading_inset: Pixels,
    draggable: bool,
    leading: Option<AnyElement>,
    center: Option<AnyElement>,
    trailing: Option<AnyElement>,
}

impl TopBar {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            surface: TopBarSurface::Canvas,
            bottom_divider: true,
            leading_inset: px(0.),
            draggable: false,
            leading: None,
            center: None,
            trailing: None,
        }
    }

    pub const fn surface(mut self, surface: TopBarSurface) -> Self {
        self.surface = surface;
        self
    }

    pub const fn bottom_divider(mut self, show: bool) -> Self {
        self.bottom_divider = show;
        self
    }

    /// Reserves extra horizontal left clearance (for example macOS native traffic lights).
    pub const fn leading_inset(mut self, inset: Pixels) -> Self {
        self.leading_inset = inset;
        self
    }

    /// Enables window dragging (`WindowControlArea::Drag`) and double-click zoom on empty space.
    pub const fn draggable(mut self, draggable: bool) -> Self {
        self.draggable = draggable;
        self
    }

    pub fn leading(mut self, element: impl IntoElement) -> Self {
        self.leading = Some(element.into_any_element());
        self
    }

    pub fn center(mut self, element: impl IntoElement) -> Self {
        self.center = Some(element.into_any_element());
        self
    }

    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    #[must_use]
    pub fn render(self, theme: &ResolvedTheme) -> Stateful<Div> {
        let bar_id = self.id;
        let pad_left = if self.leading_inset > px(12.) {
            self.leading_inset
        } else {
            px(12.)
        };
        let pad_right = if self.leading_inset > px(0.) {
            px(8.)
        } else {
            px(12.)
        };
        let slot_gap = if self.leading_inset > px(0.) {
            px(4.)
        } else {
            px(8.)
        };

        let mut row = div()
            .id((bar_id.clone(), "row"))
            .flex_1()
            .min_h_0()
            .w_full()
            .pl(pad_left)
            .pr(pad_right)
            .flex()
            .flex_row()
            .items_center()
            .gap(slot_gap);

        if self.draggable {
            row = row.window_control_area(gpui::WindowControlArea::Drag);
            #[cfg(target_os = "macos")]
            {
                row = row.on_mouse_down(
                    gpui::MouseButton::Left,
                    |event, window, _cx| {
                        if event.click_count == 2 {
                            window.titlebar_double_click();
                        }
                    },
                );
            }
            #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
            {
                row = row.on_mouse_down(
                    gpui::MouseButton::Left,
                    |event, window, _cx| {
                        if event.click_count == 2 {
                            window.zoom_window();
                        }
                    },
                );
            }
        }

        if let Some(center) = self.center {
            if let Some(leading) = self.leading {
                row = row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .when(self.draggable, InteractiveElement::occlude)
                        .child(leading),
                );
            }
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .child(center),
            );
        } else {
            let leading_slot =
                div().flex_1().min_w_0().h_full().flex().items_center();
            row = row.child(match self.leading {
                Some(leading) => leading_slot.child(leading),
                None => leading_slot,
            });
        }
        if let Some(trailing) = self.trailing {
            row = row.child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .when(self.draggable, InteractiveElement::occlude)
                    .child(trailing),
            );
        }

        div()
            .id(bar_id)
            .w_full()
            .h(px(TOP_BAR_HEIGHT))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .bg(self.surface.background(*theme))
            .text_color(theme.ink())
            .font(ui_font())
            .child(row)
            .when(self.bottom_divider, |bar| bar.child(h_divider(theme)))
    }
}

impl std::fmt::Debug for TopBar {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopBar")
            .field("id", &self.id)
            .field("surface", &self.surface)
            .field("bottom_divider", &self.bottom_divider)
            .field("leading_inset", &self.leading_inset)
            .field("draggable", &self.draggable)
            .field("has_leading", &self.leading.is_some())
            .field("has_center", &self.center.is_some())
            .field("has_trailing", &self.trailing.is_some())
            .finish()
    }
}

/// Compact counter/status badge (`5px` concentric rounded rectangle) for top-bar
/// buttons and tabs.
#[must_use]
pub fn top_bar_badge(
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> Div {
    let caption = theme.text_metrics(TextRole::Caption);
    let surface = theme.ink().opacity(if theme.dark { 0.10 } else { 0.07 });
    div()
        .flex_none()
        .px(px(5.))
        .py(px(1.))
        .rounded(px(5.))
        .bg(surface)
        .flex()
        .items_center()
        .justify_center()
        .font(ui_font())
        .text_size(caption.size)
        .line_height(caption.line_height)
        .font_weight(FontWeight::NORMAL)
        .text_color(theme.ink())
        .whitespace_nowrap()
        .child(label.into())
}

/// Single-line section/workspace title formatted for a [`TopBar`] center slot.
#[must_use]
#[track_caller]
pub fn top_bar_title(
    title: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> Div {
    let id = ElementId::CodeLocation(*std::panic::Location::caller());
    div()
        .min_w_0()
        .flex_shrink(1.0)
        .font(ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
        .child(gpui_kit::base::SelectableText::new(id, title))
}

/// Single tab entry rendered inside [`TopBarTabStrip`].
#[must_use]
pub struct TopBarTab {
    id: ElementId,
    label: SharedString,
    pinned: bool,
    active: bool,
    compact: bool,
    badge: Option<SharedString>,
    attention_dot: bool,
    icon: Option<icons::Icon>,
    on_select: Option<ClickHandler>,
    on_close: Option<(SharedString, ClickHandler)>,
}

impl TopBarTab {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            pinned: false,
            active: false,
            compact: false,
            badge: None,
            attention_dot: false,
            icon: None,
            on_select: None,
            on_close: None,
        }
    }

    pub const fn pinned(mut self, pinned: bool) -> Self {
        self.pinned = pinned;
        self
    }

    pub const fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    /// Collapses an inactive pinned tab with an icon down to icon + optional
    /// badge for narrow drawers while keeping its localized accessible name.
    pub const fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn badge(mut self, badge: impl Into<SharedString>) -> Self {
        let value = badge.into();
        self.badge = (!value.is_empty()).then_some(value);
        self
    }

    pub const fn attention_dot(mut self, attention_dot: bool) -> Self {
        self.attention_dot = attention_dot;
        self
    }

    pub fn icon(mut self, icon: icons::Icon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn on_select(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Box::new(handler));
        self
    }

    pub fn on_close(
        mut self,
        a11y_label: impl Into<SharedString>,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_close = Some((a11y_label.into(), Box::new(handler)));
        self
    }

    fn render(self, theme: ResolvedTheme) -> impl IntoElement {
        let active = self.active;
        let show_close = !self.pinned && self.on_close.is_some();
        let compact_inactive = self.compact && !active && self.icon.is_some();
        let control_h = top_bar_control_height(&theme);
        let caption = theme.text_metrics(TextRole::Caption);
        let transparent = theme.canvas().opacity(0.);
        let hover_bg =
            theme.ink().opacity(if theme.dark { 0.06 } else { 0.04 });
        let hover_ink = theme.ink();
        let fg = if active { theme.ink() } else { theme.muted() };

        let mut tab = interactive(self.id.clone(), self.label.clone(), &theme)
            .role(Role::Tab)
            .aria_selected(active)
            .h(control_h)
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(if active {
                theme.hairline()
            } else {
                transparent
            })
            .bg(if active {
                theme.tab_selected_bg()
            } else {
                transparent
            })
            .text_color(fg)
            .when(compact_inactive, |el| el.px(px(8.)))
            .when(!compact_inactive, |el| {
                el.pl(px(8.)).pr(if show_close { px(4.) } else { px(8.) })
            })
            .when(!active, |el| {
                el.hover(move |style| style.bg(hover_bg).text_color(hover_ink))
            })
            .when_some(self.icon, |el, icon| {
                el.child(icon.size(px(13.)).flex_none())
            })
            .when(!compact_inactive, |el| {
                el.child(
                    div()
                        .min_w_0()
                        .max_w(px(200.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(ui_font())
                        .text_size(caption.size)
                        .line_height(caption.line_height)
                        .font_weight(FontWeight::NORMAL)
                        .child(self.label),
                )
            })
            .when(self.attention_dot, |el| {
                el.child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded(theme.radius_pill())
                        .bg(theme.status_attention()),
                )
            })
            .when_some(self.badge, |el, badge| {
                el.child(top_bar_badge(badge, &theme))
            });

        if !self.pinned
            && let Some((close_label, on_close)) = self.on_close
        {
            let close_btn = IconButton::new(
                (self.id, "close"),
                close_label,
                icons::x().size(px(12.)),
            )
            .variant(ControlVariant::Ghost)
            .extent(px(18.))
            .render_interactive(&theme, move |event, window, cx| {
                cx.stop_propagation();
                on_close(event, window, cx);
            })
            .rounded(px(5.))
            .text_color(fg)
            .occlude();
            #[cfg(test)]
            let close_btn =
                close_btn.debug_selector(|| "top-bar-tab-close".to_owned());
            tab = tab.child(close_btn);
        }

        if let Some(on_select) = self.on_select {
            tab = tab.on_click(move |event, window, cx| {
                on_select(event, window, cx);
            });
        }
        tab
    }
}

impl std::fmt::Debug for TopBarTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopBarTab")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("pinned", &self.pinned)
            .field("active", &self.active)
            .field("compact", &self.compact)
            .field("badge", &self.badge)
            .field("attention_dot", &self.attention_dot)
            .field("has_icon", &self.icon.is_some())
            .field("has_on_select", &self.on_select.is_some())
            .field("has_on_close", &self.on_close.is_some())
            .finish()
    }
}

/// Single-row horizontally scrollable strip sharing one visual language for
/// pinned and dynamic tabs, with an optional trailing `+` trigger.
#[must_use]
pub struct TopBarTabStrip {
    id: ElementId,
    label: SharedString,
    scroll_a11y_label: Option<SharedString>,
    scroll_handle: Option<ScrollHandle>,
    tabs: Vec<TopBarTab>,
    on_add: Option<(ElementId, SharedString, ClickHandler)>,
    add_anchor: Option<(SharedString, UiContext)>,
}

impl TopBarTabStrip {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            scroll_a11y_label: None,
            scroll_handle: None,
            tabs: Vec::new(),
            on_add: None,
            add_anchor: None,
        }
    }

    pub fn scroll_a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.scroll_a11y_label = Some(label.into());
        self
    }

    pub fn track_scroll(mut self, handle: &ScrollHandle) -> Self {
        self.scroll_handle = Some(handle.clone());
        self
    }

    pub fn tabs(mut self, tabs: impl IntoIterator<Item = TopBarTab>) -> Self {
        self.tabs.extend(tabs);
        self
    }

    pub fn on_add(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_add = Some((id.into(), label.into(), Box::new(on_click)));
        self
    }

    /// Registers a measured overlay anchor wrapping strictly the trailing `+`
    /// button rather than the full tab strip.
    pub fn on_add_anchor(
        mut self,
        anchor_id: impl Into<SharedString>,
        ui: &UiContext,
    ) -> Self {
        self.add_anchor = Some((anchor_id.into(), ui.clone()));
        self
    }

    #[must_use]
    pub fn render(self, theme: &ResolvedTheme) -> Stateful<Div> {
        let strip_id = self.id;
        let scroll_a11y =
            self.scroll_a11y_label.unwrap_or_else(|| self.label.clone());
        let tab_list = div()
            .id((strip_id.clone(), "tablist"))
            .role(Role::TabList)
            .aria_label(self.label)
            .flex()
            .flex_row()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .children(self.tabs.into_iter().map(|tab| tab.render(*theme)))
            .test_support();

        let mut scroll = scroll_area((strip_id.clone(), "scroll"), theme)
            .horizontal()
            .a11y_label(scroll_a11y)
            .min_w_0()
            .flex_shrink_1()
            .viewport_style(|viewport| viewport.w_auto().flex().items_center())
            .child(tab_list);
        if let Some(handle) = &self.scroll_handle {
            scroll = scroll.track_scroll(handle);
        }

        let mut row = div()
            .id(strip_id)
            .max_w_full()
            .min_w_0()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.))
            .occlude()
            .child(scroll);

        if let Some((add_id, add_label, on_add)) = self.on_add {
            let anchor_wrap_id: ElementId = (add_id.clone(), "anchor").into();
            let add_btn =
                IconButton::new(add_id, add_label, icons::plus().size(px(14.)))
                    .variant(ControlVariant::Ghost)
                    .extent(top_bar_control_height(theme))
                    .render(theme, on_add);
            if let Some((anchor_id, ui)) = self.add_anchor {
                row = row.child(anchor_trigger(
                    div().id(anchor_wrap_id).flex_none().child(add_btn),
                    anchor_id,
                    &ui,
                ));
            } else {
                row = row.child(div().flex_none().child(add_btn));
            }
        }
        row
    }
}

impl std::fmt::Debug for TopBarTabStrip {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TopBarTabStrip")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("tab_count", &self.tabs.len())
            .field("has_on_add", &self.on_add.is_some())
            .finish_non_exhaustive()
    }
}

/// Current state rendered by [`shell_nav_controls`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ShellNavState {
    pub dock_visible: bool,
    pub can_back: bool,
    pub can_forward: bool,
    /// When `true`, the 4 shell navigation controls live in the top
    /// [`crate::WindowCaptionBar`] (Windows & Linux CSD), so dock and collapsed
    /// pane top bars do not duplicate them.
    pub hosted_in_caption_bar: bool,
}

/// Commands emitted by [`shell_nav_controls`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShellNavCommand {
    ToggleDock,
    OpenSearch,
    Back,
    Forward,
}

/// Localized accessible labels for [`shell_nav_controls`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellNavLabels {
    pub toggle_dock: SharedString,
    pub search: SharedString,
    pub back: SharedString,
    pub forward: SharedString,
}

const SPLIT_NAV_COMPACT_WIDTH: f32 = 24.0;
const CAPTION_NAV_BUTTON_EXTENT: f32 = 28.0;

struct NavButtonSpec {
    id: &'static str,
    label: SharedString,
    icon: icons::Icon,
    disabled: bool,
    active_tint: bool,
    command: ShellNavCommand,
}

fn shell_nav_button(
    spec: NavButtonSpec,
    width: Option<Pixels>,
    extent: Pixels,
    theme: ResolvedTheme,
    on_command: impl Fn(ShellNavCommand, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let command = spec.command;
    let mut btn = IconButton::new(
        spec.id,
        spec.label,
        spec.icon.size(px(15.)).text_color(if spec.active_tint {
            theme.ink()
        } else {
            theme.toolbar_icon()
        }),
    )
    .variant(ControlVariant::Ghost)
    .extent(extent)
    .disabled(spec.disabled);
    if let Some(width) = width {
        btn = btn.width(width);
    }
    btn.render(&theme, move |_, window, cx| {
        on_command(command, window, cx);
    })
}

fn shell_nav_split_groups_with_extent(
    state: ShellNavState,
    labels: ShellNavLabels,
    compact_width: bool,
    extent: Pixels,
    theme: ResolvedTheme,
    on_command: impl Fn(ShellNavCommand, &mut Window, &mut App) + Clone + 'static,
) -> (Div, Div) {
    let width = compact_width.then(|| px(SPLIT_NAV_COMPACT_WIDTH));

    let leading = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .occlude()
        .child(shell_nav_button(
            NavButtonSpec {
                id: "titlebar-toggle-dock",
                label: labels.toggle_dock,
                icon: icons::panel_left(),
                disabled: false,
                active_tint: state.dock_visible,
                command: ShellNavCommand::ToggleDock,
            },
            width,
            extent,
            theme,
            on_command.clone(),
        ))
        .child(shell_nav_button(
            NavButtonSpec {
                id: "titlebar-search",
                label: labels.search,
                icon: icons::search(),
                disabled: false,
                active_tint: false,
                command: ShellNavCommand::OpenSearch,
            },
            width,
            extent,
            theme,
            on_command.clone(),
        ));

    let trailing = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .occlude()
        .child(shell_nav_button(
            NavButtonSpec {
                id: "titlebar-back",
                label: labels.back,
                icon: icons::arrow_left(),
                disabled: !state.can_back,
                active_tint: false,
                command: ShellNavCommand::Back,
            },
            width,
            extent,
            theme,
            on_command.clone(),
        ))
        .child(shell_nav_button(
            NavButtonSpec {
                id: "titlebar-forward",
                label: labels.forward,
                icon: icons::arrow_right(),
                disabled: !state.can_forward,
                active_tint: false,
                command: ShellNavCommand::Forward,
            },
            width,
            extent,
            theme,
            on_command,
        ));

    (leading, trailing)
}

/// Splits the four shell nav buttons into left and right groups.
///
/// When `compact_width` is `true`, button width compacts to `24px` so all four
/// controls plus `MACOS_TRAFFIC_LIGHT_INSET` (`76px`) fit inside `DOCK_MIN_WIDTH`
/// (`200px`) at every density and font size.
#[must_use]
pub fn shell_nav_split_groups(
    state: ShellNavState,
    labels: ShellNavLabels,
    compact_width: bool,
    theme: &ResolvedTheme,
    on_command: impl Fn(ShellNavCommand, &mut Window, &mut App) + Clone + 'static,
) -> (Div, Div) {
    shell_nav_split_groups_with_extent(
        state,
        labels,
        compact_width,
        top_bar_control_height(theme),
        *theme,
        on_command,
    )
}

/// Renders the 4 shell navigation controls inside [`crate::WindowCaptionBar`]
/// on Windows and Linux CSD.
///
/// Uses a fixed `28px` button extent so icons stay centered inside the `36px`
/// caption bar at every density/font size, with no trailing vertical divider.
#[must_use]
pub fn shell_nav_caption_controls(
    state: ShellNavState,
    labels: ShellNavLabels,
    theme: &ResolvedTheme,
    on_command: impl Fn(ShellNavCommand, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let (leading, trailing) = shell_nav_split_groups_with_extent(
        state,
        labels,
        false,
        px(CAPTION_NAV_BUTTON_EXTENT),
        *theme,
        on_command,
    );
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(8.))
        .occlude()
        .child(leading)
        .child(trailing)
}

/// Renders the compact collapsed-dock shell navigation strip.
///
/// Preserves stable IDs (`titlebar-toggle-dock`, `titlebar-search`,
/// `titlebar-back`, `titlebar-forward`) and adds a trailing `1px` vertical
/// hairline divider separating nav controls from the page title.
#[must_use]
pub fn shell_nav_controls(
    state: ShellNavState,
    labels: ShellNavLabels,
    theme: &ResolvedTheme,
    on_command: impl Fn(ShellNavCommand, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    let (leading, trailing) =
        shell_nav_split_groups(state, labels, false, theme, on_command);
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(2.))
        .occlude()
        .child(leading)
        .child(trailing)
        .child(
            div()
                .ml(px(6.))
                .w(px(1.))
                .h(px(16.))
                .flex_none()
                .bg(theme.hairline()),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ThemeMode, ThemeOptions};
    use gpui::{
        Context, Modifiers, Render, TestAppContext, VisualTestContext,
        accesskit, size,
    };
    use gpui_kit::test::TestQueryExt as _;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[test]
    fn top_bar_control_height_respects_density_and_32px_ceiling() {
        for font_size in 12..=16_u8 {
            for density in Density::ALL {
                let theme = ResolvedTheme::resolve(
                    ThemeOptions {
                        density,
                        font_size,
                        ..ThemeOptions::default()
                    },
                    false,
                );
                let h = top_bar_control_height(&theme);
                assert!(
                    h <= px(32.0),
                    "control height {h:?} exceeds 32px for density={density:?}, font_size={font_size}"
                );
                assert!(
                    h >= px(28.0),
                    "control height {h:?} below 28px floor for density={density:?}, font_size={font_size}"
                );
            }
        }

        let compact = ResolvedTheme::resolve(
            ThemeOptions {
                density: Density::Compact,
                font_size: 14,
                ..ThemeOptions::default()
            },
            false,
        );
        let regular = ResolvedTheme::resolve(
            ThemeOptions {
                density: Density::Regular,
                font_size: 14,
                ..ThemeOptions::default()
            },
            false,
        );
        let comfortable = ResolvedTheme::resolve(
            ThemeOptions {
                density: Density::Comfortable,
                font_size: 14,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(top_bar_control_height(&compact), px(28.0));
        assert_eq!(top_bar_control_height(&regular), px(30.0));
        assert_eq!(top_bar_control_height(&comfortable), px(32.0));
    }

    #[gpui::test]
    fn top_bar_height_is_44px_and_tabs_and_nav_behave_as_specified(
        cx: &mut TestAppContext,
    ) {
        struct TopBarHarness {
            theme: ResolvedTheme,
            active_tab: SharedString,
            compact: bool,
            scroll_handle: ScrollHandle,
            events: Rc<RefCell<Vec<String>>>,
            nav_commands: Rc<RefCell<Vec<ShellNavCommand>>>,
            nav_state: ShellNavState,
        }

        impl Render for TopBarHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let events_sel_pin = Rc::clone(&self.events);
                let events_sel_dyn = Rc::clone(&self.events);
                let events_close_dyn = Rc::clone(&self.events);
                let events_add = Rc::clone(&self.events);
                let commands = Rc::clone(&self.nav_commands);

                let pinned_tab = TopBarTab::new("tab-pin", "Pinned")
                    .pinned(true)
                    .active(self.active_tab == "tab-pin")
                    .compact(self.compact)
                    .icon(icons::folder())
                    .badge("3")
                    .attention_dot(true)
                    .on_select(move |_, _, _| {
                        events_sel_pin.borrow_mut().push("select:pin".into());
                    })
                    .on_close("Close Pinned", {
                        let events = Rc::clone(&self.events);
                        move |_, _, _| {
                            events.borrow_mut().push("close:pin".into());
                        }
                    });

                let dynamic_tab = TopBarTab::new("tab-dyn", "Dynamic")
                    .pinned(false)
                    .active(self.active_tab == "tab-dyn")
                    .icon(icons::file_text())
                    .on_select(move |_, _, _| {
                        events_sel_dyn.borrow_mut().push("select:dyn".into());
                    })
                    .on_close("Close Dynamic", move |_, _, _| {
                        events_close_dyn.borrow_mut().push("close:dyn".into());
                    });

                let strip = TopBarTabStrip::new("test-tabs", "Open tabs")
                    .scroll_a11y_label("Tab strip scroll area")
                    .track_scroll(&self.scroll_handle)
                    .tabs([pinned_tab, dynamic_tab])
                    .on_add("add-tab", "Add tab", move |_, _, _| {
                        events_add.borrow_mut().push("add".into());
                    });

                let nav = shell_nav_controls(
                    self.nav_state,
                    ShellNavLabels {
                        toggle_dock: "Toggle dock".into(),
                        search: "Search".into(),
                        back: "Back".into(),
                        forward: "Forward".into(),
                    },
                    &self.theme,
                    move |cmd, _, _| {
                        commands.borrow_mut().push(cmd);
                    },
                );

                let bar = TopBar::new("main-top-bar")
                    .surface(TopBarSurface::Canvas)
                    .leading(nav)
                    .center(strip.render(&self.theme))
                    .trailing(top_bar_badge("42", &self.theme))
                    .render(&self.theme)
                    .debug_selector(|| "top-bar-root".to_owned());

                let _ = cx;
                div().id("harness-root").w(px(640.)).h(px(200.)).child(bar)
            }
        }

        let events = Rc::new(RefCell::new(Vec::new()));
        let nav_commands = Rc::new(RefCell::new(Vec::new()));
        let dark_theme = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                density: Density::Comfortable,
                font_size: 16,
                ..ThemeOptions::default()
            },
            false,
        );

        let (view, vcx) = cx.add_window_view(|_, _| TopBarHarness {
            theme: dark_theme,
            active_tab: "tab-dyn".into(),
            compact: true,
            scroll_handle: ScrollHandle::new(),
            events: Rc::clone(&events),
            nav_commands: Rc::clone(&nav_commands),
            nav_state: ShellNavState {
                dock_visible: true,
                can_back: true,
                can_forward: false,
                hosted_in_caption_bar: false,
            },
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let bar_bounds = vcx
            .debug_bounds("top-bar-root")
            .expect("top-bar-root must paint");
        assert_eq!(bar_bounds.size.height, px(TOP_BAR_HEIGHT));
        assert_eq!(bar_bounds.size.height, px(44.0));

        // Pinned tab must omit close button even if `on_close` was passed;
        // dynamic tab must render its close button.
        let (pin_inactive_bounds, dyn_tab_bounds, add_bounds) =
            vcx.update(|window, _| {
                assert!(
                    window.find_all_by_label("Close Pinned").is_empty(),
                    "pinned tab must omit close button"
                );
                let dyn_close = window.find_all_by_label("Close Dynamic");
                assert_eq!(
                    dyn_close
                        .iter()
                        .filter(|n| n.visible()
                            && n.role() == Some(accesskit::Role::Button))
                        .count(),
                    1,
                    "dynamic tab must render one visible close button"
                );
                let tab_nodes = window.find_all_by_role(accesskit::Role::Tab);
                assert_eq!(
                    tab_nodes.iter().filter(|n| n.visible()).count(),
                    2,
                    "both tabs must expose Role::Tab"
                );
                assert_eq!(
                    window
                        .find_all_by_role(accesskit::Role::TabList)
                        .iter()
                        .filter(|n| n.visible())
                        .count(),
                    1
                );
                let pin_node = window
                    .find_all_by_label("Pinned")
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Tab)
                    })
                    .expect("pinned tab");
                assert_eq!(pin_node.selected(), Some(false));
                let dyn_node = window
                    .find_all_by_label("Dynamic")
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Tab)
                    })
                    .expect("dynamic tab");
                assert_eq!(dyn_node.selected(), Some(true));
                let add_node = window
                    .find_all_by_label("Add tab")
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Button)
                    })
                    .expect("add tab button");
                (pin_node.bounds(), dyn_node.bounds(), add_node.bounds())
            });
        // Non-overflowing `+` button sits directly after the last tab.
        assert!(
            add_bounds.origin.x >= dyn_tab_bounds.right()
                && add_bounds.origin.x <= dyn_tab_bounds.right() + px(16.),
            "non-overflowing + button should hug last tab: dyn={dyn_tab_bounds:?}, add={add_bounds:?}"
        );

        // Clicking dynamic close button must fire ONLY `close:dyn`, NOT `select:dyn`.
        let close_center = vcx.update(|window, _| {
            window
                .find_all_by_label("Close Dynamic")
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("dynamic close button")
                .bounds()
                .center()
        });
        vcx.simulate_click(close_center, Modifiers::none());
        assert_eq!(events.borrow().as_slice(), ["close:dyn"]);

        // Clicking dynamic tab body (away from `×`) fires ONLY `select:dyn`.
        events.borrow_mut().clear();
        let dyn_body = gpui::point(
            dyn_tab_bounds.origin.x + px(12.),
            dyn_tab_bounds.center().y,
        );
        vcx.simulate_click(dyn_body, Modifiers::none());
        assert_eq!(events.borrow().as_slice(), ["select:dyn"]);

        // Clicking pinned tab (compact inactive with icon+badge) fires `select:pin`.
        events.borrow_mut().clear();
        vcx.simulate_click(pin_inactive_bounds.center(), Modifiers::none());
        assert_eq!(events.borrow().as_slice(), ["select:pin"]);

        // Activating the compact pinned tab expands it to show its full label.
        view.update(vcx, |this, cx| {
            this.active_tab = "tab-pin".into();
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let pin_active_bounds = vcx.update(|window, _| {
            let pin_node = window
                .find_all_by_label("Pinned")
                .into_iter()
                .find(|n| n.visible() && n.role() == Some(accesskit::Role::Tab))
                .expect("active pinned tab");
            assert_eq!(pin_node.selected(), Some(true));
            pin_node.bounds()
        });
        assert!(
            pin_active_bounds.size.width > pin_inactive_bounds.size.width,
            "active compact pinned tab must expand to show label: active={pin_active_bounds:?}, inactive={pin_inactive_bounds:?}"
        );

        // Clicking `+` add trigger fires `add`.
        events.borrow_mut().clear();
        let add_center = vcx.update(|window, _| {
            window
                .find_all_by_label("Add tab")
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .expect("add tab button")
                .bounds()
                .center()
        });
        vcx.simulate_click(add_center, Modifiers::none());
        assert_eq!(events.borrow().as_slice(), ["add"]);

        // Clicking nav controls: enabled buttons emit commands; disabled Forward does not.
        for label in ["Toggle dock", "Search", "Back", "Forward"] {
            let center = vcx.update(|window, _| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Button)
                    })
                    .unwrap_or_else(|| panic!("missing nav button {label}"))
                    .bounds()
                    .center()
            });
            vcx.simulate_click(center, Modifiers::none());
        }
        assert_eq!(
            nav_commands.borrow().as_slice(),
            [
                ShellNavCommand::ToggleDock,
                ShellNavCommand::OpenSearch,
                ShellNavCommand::Back,
            ]
        );

        // Enable forward and click again -> emits Forward.
        nav_commands.borrow_mut().clear();
        view.update(vcx, |this, cx| {
            this.nav_state.can_forward = true;
            cx.notify();
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let forward_center = vcx.update(|window, _| {
            window
                .find_all_by_label("Forward")
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .expect("forward button")
                .bounds()
                .center()
        });
        vcx.simulate_click(forward_center, Modifiers::none());
        assert_eq!(
            nav_commands.borrow().as_slice(),
            [ShellNavCommand::Forward]
        );
    }

    #[gpui::test]
    fn tab_strip_scrolls_horizontally_on_overflow_while_keeping_44px_single_row(
        cx: &mut TestAppContext,
    ) {
        struct OverflowHarness {
            theme: ResolvedTheme,
            scroll_handle: ScrollHandle,
        }

        impl Render for OverflowHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let strip = TopBarTabStrip::new("overflow-tabs", "Tabs")
                    .track_scroll(&self.scroll_handle)
                    .tabs((0..10_usize).map(|i| {
                        TopBarTab::new(
                            ("overflow-tab", i),
                            format!("Workspace Tab {i}"),
                        )
                        .active(i == 0)
                    }))
                    .on_add("overflow-add", "New tab", |_, _, _| {});
                let bar = TopBar::new("overflow-top-bar")
                    .surface(TopBarSurface::Card)
                    .center(strip.render(&self.theme))
                    .render(&self.theme)
                    .debug_selector(|| "overflow-bar".to_owned());
                let dock_bar = TopBar::new("dock-top-bar")
                    .surface(TopBarSurface::Dock)
                    .bottom_divider(false)
                    .leading(div().child("Workspace"))
                    .trailing(top_bar_badge("2", &self.theme))
                    .render(&self.theme)
                    .debug_selector(|| "dock-bar".to_owned());
                div()
                    .id("overflow-root")
                    .w(px(320.))
                    .h(px(120.))
                    .flex()
                    .flex_col()
                    .child(bar)
                    .child(dock_bar)
            }
        }

        let (view, vcx) = cx.add_window_view(|_, _| OverflowHarness {
            theme: ResolvedTheme::default(),
            scroll_handle: ScrollHandle::new(),
        });
        draw_once(vcx);

        let bar_bounds = vcx
            .debug_bounds("overflow-bar")
            .expect("overflow-bar must paint");
        assert_eq!(bar_bounds.size.height, px(TOP_BAR_HEIGHT));
        assert_eq!(bar_bounds.size.width, px(320.));
        let dock_bounds =
            vcx.debug_bounds("dock-bar").expect("dock-bar must paint");
        assert_eq!(dock_bounds.size.height, px(TOP_BAR_HEIGHT));
        assert_eq!(dock_bounds.size.width, px(320.));

        let vp_bounds =
            view.read_with(vcx, |this, _| this.scroll_handle.bounds());
        let max_offset =
            view.read_with(vcx, |this, _| this.scroll_handle.max_offset());
        assert!(
            vp_bounds.size.width > px(200.) && vp_bounds.size.height >= px(28.),
            "horizontal scroll viewport must retain non-collapsed bounds; got {vp_bounds:?}"
        );
        assert!(
            max_offset.x > px(100.),
            "10 tabs inside 320px TopBar must scroll horizontally; got {max_offset:?}"
        );
        assert_eq!(
            max_offset.y,
            px(0.),
            "single-row tab strip must never overflow vertically; got {max_offset:?}"
        );

        let add_bounds = vcx.update(|window, _| {
            window
                .find_all_by_label("New tab")
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("add button stays visible on overflow")
                .bounds()
        });
        assert!(
            add_bounds.right() <= px(320.)
                && add_bounds.size == size(px(28.), px(28.)),
            "trailing + button must stay inside 320px bar; got {add_bounds:?}"
        );
    }

    #[gpui::test]
    fn split_dock_nav_clears_macos_inset_at_min_dock_width_and_aligns_symmetrically(
        cx: &mut TestAppContext,
    ) {
        struct DockNavHarness {
            theme: ResolvedTheme,
            width: f32,
            leading_inset: f32,
            draggable: bool,
        }

        impl Render for DockNavHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let labels = ShellNavLabels {
                    toggle_dock: "Toggle dock".into(),
                    search: "Search".into(),
                    back: "Back".into(),
                    forward: "Forward".into(),
                };
                let (leading, trailing) = shell_nav_split_groups(
                    ShellNavState {
                        dock_visible: true,
                        can_back: true,
                        can_forward: true,
                        hosted_in_caption_bar: false,
                    },
                    labels,
                    self.leading_inset > 0.0,
                    &self.theme,
                    |_, _, _| {},
                );
                let bar = TopBar::new("dock-nav-test")
                    .surface(TopBarSurface::Dock)
                    .leading_inset(px(self.leading_inset))
                    .draggable(self.draggable)
                    .leading(leading)
                    .trailing(trailing)
                    .render(&self.theme)
                    .debug_selector(|| "dock-nav-bar".to_owned());
                div().w(px(self.width)).h(px(80.)).child(bar)
            }
        }

        let comfortable = ResolvedTheme::resolve(
            ThemeOptions {
                density: Density::Comfortable,
                font_size: 16,
                ..ThemeOptions::default()
            },
            false,
        );
        // Inner width of dock-top-bar inside a 200px DOCK_MIN_WIDTH column
        // after 6px resize handle + 1px divider is 193px.
        let (view, vcx) = cx.add_window_view(|_, _| DockNavHarness {
            theme: comfortable,
            width: 193.0,
            leading_inset: crate::MACOS_TRAFFIC_LIGHT_INSET,
            draggable: true,
        });
        draw_once(vcx);

        let bar = vcx.debug_bounds("dock-nav-bar").expect("dock bar paints");
        vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Button)
                    })
                    .unwrap_or_else(|| panic!("missing button {label}"))
                    .bounds()
            };
            let toggle = find("Toggle dock");
            let search = find("Search");
            let back = find("Back");
            let forward = find("Forward");
            assert!(
                toggle.left() >= bar.left() + px(75.5),
                "toggle {toggle:?} must clear 76px traffic-light inset on {bar:?}"
            );
            assert!(
                search.right() < back.left(),
                "left pair {search:?} must not overlap right pair {back:?}"
            );
            assert!(
                forward.right() <= bar.right() + px(0.5),
                "forward {forward:?} must fit within min-width dock bar {bar:?}"
            );
        });

        // Standard 248px non-inset dock renders symmetrical flush-left and flush-right groups.
        view.update(vcx, |this, cx| {
            this.width = 248.0;
            this.leading_inset = 0.0;
            this.draggable = false;
            cx.notify();
        });
        draw_once(vcx);
        let wide_bar = vcx
            .debug_bounds("dock-nav-bar")
            .expect("wide dock bar paints");
        vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Button)
                    })
                    .unwrap_or_else(|| panic!("missing button {label}"))
                    .bounds()
            };
            let toggle = find("Toggle dock");
            let search = find("Search");
            let back = find("Back");
            let forward = find("Forward");
            assert!(toggle.left() - wide_bar.left() <= px(16.0));
            assert!(wide_bar.right() - forward.right() <= px(16.0));
            assert!(back.left() - search.right() >= px(40.0));
        });
    }

    #[gpui::test]
    fn shell_nav_caption_controls_lock_28px_extent_and_dispatch_commands(
        cx: &mut TestAppContext,
    ) {
        struct CaptionNavHarness {
            theme: ResolvedTheme,
            state: ShellNavState,
            commands: Rc<RefCell<Vec<ShellNavCommand>>>,
        }

        impl Render for CaptionNavHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let commands = Rc::clone(&self.commands);
                let controls = shell_nav_caption_controls(
                    self.state,
                    ShellNavLabels {
                        toggle_dock: "Toggle dock".into(),
                        search: "Search".into(),
                        back: "Back".into(),
                        forward: "Forward".into(),
                    },
                    &self.theme,
                    move |cmd, _, _| {
                        commands.borrow_mut().push(cmd);
                    },
                );
                div()
                    .w(px(320.))
                    .h(px(crate::WINDOW_CAPTION_HEIGHT))
                    .flex()
                    .items_center()
                    .child(controls)
            }
        }

        let commands = Rc::new(RefCell::new(Vec::new()));
        let comfortable = ResolvedTheme::resolve(
            ThemeOptions {
                density: Density::Comfortable,
                font_size: 16,
                ..ThemeOptions::default()
            },
            false,
        );
        let (_view, vcx) = cx.add_window_view(|_, _| CaptionNavHarness {
            theme: comfortable,
            state: ShellNavState {
                dock_visible: true,
                can_back: true,
                can_forward: false,
                hosted_in_caption_bar: true,
            },
            commands: Rc::clone(&commands),
        });
        draw_once(vcx);

        let (toggle, search, back, forward) = vcx.update(|window, _| {
            let find = |label: &str| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(|n| {
                        n.visible() && n.role() == Some(accesskit::Role::Button)
                    })
                    .unwrap_or_else(|| panic!("missing button {label}"))
                    .bounds()
            };
            (
                find("Toggle dock"),
                find("Search"),
                find("Back"),
                find("Forward"),
            )
        });

        for (name, bounds) in [
            ("toggle", toggle),
            ("search", search),
            ("back", back),
            ("forward", forward),
        ] {
            assert_eq!(
                bounds.size.width,
                px(CAPTION_NAV_BUTTON_EXTENT),
                "{name} width must lock to 28px at Comfortable/16px"
            );
            assert_eq!(
                bounds.size.height,
                px(CAPTION_NAV_BUTTON_EXTENT),
                "{name} height must lock to 28px at Comfortable/16px"
            );
        }
        assert!(toggle.right() <= search.left());
        assert!(search.right() < back.left());
        assert!(back.right() <= forward.left());

        vcx.simulate_click(toggle.center(), Modifiers::none());
        vcx.simulate_click(search.center(), Modifiers::none());
        vcx.simulate_click(back.center(), Modifiers::none());
        vcx.simulate_click(forward.center(), Modifiers::none());
        assert_eq!(
            *commands.borrow(),
            vec![
                ShellNavCommand::ToggleDock,
                ShellNavCommand::OpenSearch,
                ShellNavCommand::Back,
            ]
        );
    }

    fn draw_once(cx: &mut VisualTestContext) {
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}
