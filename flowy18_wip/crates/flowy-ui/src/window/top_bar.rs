//! Unified 44px top-bar chrome, tab strips, badges, and shell navigation controls.

use crate::prelude::*;
use crate::{
    Density, IconButton, ResolvedTheme, TextRole, UiContext, h_divider, icons,
    interactive, scroll_area, ui_font,
};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement,
    ParentElement, Pixels, RenderOnce, Role, ScrollHandle, SharedString,
    Styled, Window, div, prelude::*, px,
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
#[derive(IntoElement)]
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
    debug_selector: Option<SharedString>,
    theme_override: Option<ResolvedTheme>,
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
            debug_selector: None,
            theme_override: None,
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

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for TopBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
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

        let mut row = h_flex()
            .id((bar_id.clone(), "row"))
            .flex_1()
            .min_h_0()
            .w_full()
            .pl(pad_left)
            .pr(pad_right)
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
                    h_flex()
                        .flex_none()
                        .when(self.draggable, InteractiveElement::occlude)
                        .child(leading),
                );
            }
            row = row.child(h_flex().flex_fill().h_full().child(center));
        } else {
            let leading_slot = h_flex().flex_fill().h_full();
            row = row.child(match self.leading {
                Some(leading) => leading_slot.child(leading),
                None => leading_slot,
            });
        }
        if let Some(trailing) = self.trailing {
            row = row.child(
                h_flex()
                    .flex_none()
                    .when(self.draggable, InteractiveElement::occlude)
                    .child(trailing),
            );
        }

        let mut bar = v_flex()
            .id(bar_id)
            .w_full()
            .h(px(TOP_BAR_HEIGHT))
            .flex_shrink_0()
            .bg(self.surface.background(theme))
            .text_color(theme.ink())
            .font(ui_font())
            .child(row)
            .when(self.bottom_divider, |bar| {
                bar.child(h_divider().theme(theme))
            });
        if let Some(key) = self.debug_selector {
            bar = bar.debug_selector(move || key.to_string());
        }
        bar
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
            .finish_non_exhaustive()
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
        let fg = if active {
            theme.selected_ink()
        } else {
            theme.muted()
        };

        let mut tab = interactive(self.id.clone(), self.label.clone(), &theme)
            .role(Role::Tab)
            .aria_selected(active)
            .h(control_h)
            .flex_none()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .relative()
            .border_1()
            .border_color(transparent)
            .when(active, |tab| {
                tab.child(
                    div()
                        .absolute()
                        .bottom_0()
                        .left(px(7.))
                        .right(px(7.))
                        .h(px(1.))
                        .bg(theme.ink().opacity(0.65)),
                )
            })
            .text_color(fg)
            .when(compact_inactive, |el| el.px(px(8.)))
            .when(!compact_inactive, |el| {
                el.pl(px(8.)).pr(if show_close { px(4.) } else { px(8.) })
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
                (self.id.clone(), "close"),
                close_label,
                icons::x().size(px(12.)),
            )
            .extent(px(18.))
            .rounded(px(5.))
            .text_color(fg)
            .occlude()
            .theme(theme)
            .on_click(move |event, window, cx| {
                cx.stop_propagation();
                on_close(event, window, cx);
            });
            #[cfg(test)]
            let close_btn = close_btn.debug_selector("top-bar-tab-close");
            tab = tab.child(close_btn);
        }

        if let Some(on_select) = self.on_select {
            tab = tab.on_click(move |event, window, cx| {
                on_select(event, window, cx);
            });
        }
        crate::motion::navigation_hover(
            self.id,
            tab,
            theme,
            active,
            theme.motion_policy(),
        )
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
#[derive(IntoElement)]
#[must_use]
pub struct TopBarTabStrip {
    id: ElementId,
    label: SharedString,
    scroll_a11y_label: Option<SharedString>,
    scroll_handle: Option<ScrollHandle>,
    tabs: Vec<TopBarTab>,
    on_add: Option<(ElementId, SharedString, ClickHandler)>,
    add_anchor: Option<(SharedString, UiContext)>,
    theme_override: Option<ResolvedTheme>,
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
            theme_override: None,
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

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for TopBarTabStrip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let strip_id = self.id;
        let scroll_a11y =
            self.scroll_a11y_label.unwrap_or_else(|| self.label.clone());
        let tab_list = h_flex()
            .id((strip_id.clone(), "tablist"))
            .role(Role::TabList)
            .aria_label(self.label)
            .flex_none()
            .gap(px(4.))
            .children(self.tabs.into_iter().map(|tab| tab.render(theme)))
            .test_support();

        let mut scroll = scroll_area((strip_id.clone(), "scroll"), &theme)
            .horizontal()
            .a11y_label(scroll_a11y)
            .min_w_0()
            .flex_shrink_1()
            .viewport_style(|viewport| viewport.w_auto().flex().items_center())
            .child(tab_list);
        if let Some(handle) = &self.scroll_handle {
            scroll = scroll.track_scroll(handle);
        }

        let mut row = h_flex()
            .id(strip_id)
            .max_w_full()
            .min_w_0()
            .gap(px(4.))
            .occlude()
            .child(scroll);

        if let Some((add_id, add_label, on_add)) = self.on_add {
            let mut add_btn =
                IconButton::new(add_id, add_label, icons::plus().size(px(14.)))
                    .extent(top_bar_control_height(&theme))
                    .flex_none()
                    .theme(theme)
                    .on_click(on_add);
            if let Some((anchor_id, ui)) = self.add_anchor {
                add_btn = add_btn.anchor(anchor_id, &ui);
            }
            row = row.child(add_btn);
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
) -> IconButton {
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
    .extent(extent)
    .disabled(spec.disabled);
    if let Some(width) = width {
        btn = btn.width(width);
    }
    btn.theme(theme).on_click(move |_, window, cx| {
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

    let leading = h_flex()
        .flex_none()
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

    let trailing = h_flex()
        .flex_none()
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
    h_flex()
        .flex_none()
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
    h_flex()
        .flex_none()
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
#[path = "top_bar_tests.rs"]
mod tests;
