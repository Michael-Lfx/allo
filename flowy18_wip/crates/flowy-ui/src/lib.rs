//! Shared look tokens for Flowy screens.
//!
//! Before restructuring a screen, read "GPUI layout traps" in the crate-level
//! `DESIGN.md`: `w_full` collapsing inside centred rows, `scrollbar_width(0)`
//! disabling scroll, stale `viewport_size`, and unreliable absolute positioning
//! are all behaviours that compile fine and fail only when run.

mod components;
pub mod icons;
pub mod prelude;
mod tokens;
mod traits;
mod window;

pub use traits::{
    ActiveTheme, Clickable, Disableable, FixedWidth, GlobalTheme, StyledExt,
    Toggleable, h_flex, v_flex,
};

pub use components::button::{
    Button, IconButton, button, install_initial_tab_focus, interactive,
};
pub use components::feedback::*;
pub use components::form_controls::*;
pub use components::overlays::*;
pub use components::panel_card::PanelCard;
pub use components::progress_ring::ProgressRing;
pub use components::scroll::{
    self, ScrollArea, ScrollbarAxis, ScrollbarMode, install_scrollbar_motion,
    scroll_area, scroll_list_host,
};
pub use components::segmented_tabs::{
    FilterTabs, SegmentedControl, SegmentedOption, filter_chip, icon_segment,
    icon_segment_group,
};
pub use components::selectable;
pub use components::surfaces::{
    Divider, ObjectCard, SettingRow, SettingSection, h_divider, v_divider,
};
pub use components::tooltip::tooltip_trigger;
pub use tokens::context::*;
pub use tokens::motion;
pub use tokens::theme::*;
pub use tokens::typeface::{
    PAGE_INSET, PAGE_MAX_WIDTH, PageColumn, SectionHeader, Text, TextRole,
    Title, TitleLevel, TypeMetrics, init_system_fonts, mono_font, page_inset,
    ui_font, ui_font_for_locale,
};
pub(crate) use window::backdrop_blur;
pub use window::caption_bar::{
    MACOS_TRAFFIC_LIGHT_INSET, WINDOW_CAPTION_HEIGHT, WindowCaptionBar,
    WindowCaptionLabels, should_render_custom_caption_bar,
};
pub use window::native_titlebar::sync_native_titlebar_appearance;
pub use window::panel_resize::{
    PANEL_RESIZE_HIT_W, PanelResizeDrag, PanelResizeEdge, h_resize_handle,
    panel_resize_capture,
};
pub use window::top_bar::{
    ShellNavCommand, ShellNavLabels, ShellNavState, TOP_BAR_HEIGHT, TopBar,
    TopBarSurface, TopBarTab, TopBarTabStrip, shell_nav_caption_controls,
    shell_nav_controls, shell_nav_split_groups, top_bar_badge,
    top_bar_control_height, top_bar_title,
};

use gpui::{Div, Stateful};
use serde::{Deserialize, Serialize};

/// The element type returned by the crate's interactive builders.
///
/// With the `test-support` feature this is an observation wrapper that
/// registers the node for UI queries; without it the builders return the plain
/// `Stateful<Div>` unchanged. Callers therefore see one type in both builds, and
/// release code keeps the exact element it always had.
///
/// Observation must stay at the *end* of a builder chain: `Observed` forwards
/// `Styled`, `ParentElement` and `InteractiveElement`, so later calls still
/// work, but its `PrepaintState` stops being `Option<Hitbox>` and a second
/// `test_support()` becomes an identity call.
pub type InteractiveDiv = gpui_kit::base::ObservedElement<Stateful<Div>>;

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Accent {
    #[default]
    Default = 0,
    Blue = 1,
    Green = 2,
    Orange = 3,
    Red = 4,
    Purple = 5,
}

impl Accent {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::Blue,
        Self::Green,
        Self::Orange,
        Self::Red,
        Self::Purple,
    ];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Default => "look.default",
            Self::Blue => "look.blue",
            Self::Green => "look.green",
            Self::Orange => "look.orange",
            Self::Red => "look.red",
            Self::Purple => "look.purple",
        }
    }
}

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Density {
    #[default]
    Compact = 0,
    Regular = 1,
    Comfortable = 2,
}

impl Density {
    pub const ALL: [Self; 3] =
        [Self::Compact, Self::Regular, Self::Comfortable];

    #[must_use]
    pub const fn key(self) -> &'static str {
        match self {
            Self::Compact => "look.compact",
            Self::Regular => "look.regular",
            Self::Comfortable => "look.comfortable",
        }
    }
}
