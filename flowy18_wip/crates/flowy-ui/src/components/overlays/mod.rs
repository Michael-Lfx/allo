//! Window-scoped overlay presentation and focus lifetime.
//!
//! The host stores presentation metadata only. Its close events are requests:
//! the application owns the business state and confirms closure by rendering
//! the next scope (or `None`). Popovers use measured window coordinates.

mod host;
mod modal_shell;
mod popover;
mod split_modal_shell;
#[cfg(test)]
mod tests;

use crate::ResolvedTheme;
use gpui::{App, Pixels, SharedString, Window, point, px};
use std::rc::Rc;

pub use host::OverlayHost;
pub use modal_shell::{ModalShell, dialog, modal_layer};
pub use popover::{
    PrepaintBounds, anchor_trigger, information_popover, menu, menu_item,
    menu_item_with_icon, popover, popover_above, popover_beside,
    popover_with_peer, tooltip,
};
pub use split_modal_shell::SplitModalShell;

type TooltipDismiss = Rc<dyn Fn(&mut Window, &mut App)>;
type ModalCloseHandler =
    Box<dyn Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static>;

/// Guaranteed safety margin around centered modal shells on all four edges.
pub const MODAL_VIEWPORT_INSET: Pixels = px(24.);
/// Standard top header height for [`ModalShell`] and [`SplitModalShell`].
pub const MODAL_HEADER_HEIGHT: Pixels = px(56.);
/// Fixed left navigation rail width for [`SplitModalShell`].
pub const SPLIT_MODAL_RAIL_WIDTH: Pixels = px(224.);
/// Default stable height for [`SplitModalShell`] so tab switches never jump.
pub const SPLIT_MODAL_DEFAULT_HEIGHT: Pixels = px(640.);

/// Standard modal width tiers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ModalSize {
    /// Compact confirmation, rename, and single-input dialogs (`460px`).
    Compact,
    /// Standard form and import dialogs (`640px`).
    #[default]
    Medium,
    /// Wide split-pane modals such as Settings, Skills, and previews (`960px`).
    Large,
}

impl ModalSize {
    #[must_use]
    pub const fn max_width(self) -> Pixels {
        match self {
            Self::Compact => px(460.),
            Self::Medium => px(640.),
            Self::Large => px(960.),
        }
    }
}

fn modal_shadow(theme: ResolvedTheme) -> Vec<gpui::BoxShadow> {
    let base = gpui::rgb(0x000a_0a0a);
    let (ambient, key) = if theme.dark {
        (0.42, 0.28)
    } else {
        (0.14, 0.08)
    };
    vec![
        gpui::BoxShadow {
            color: base.opacity(ambient).into(),
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(-8.),
            inset: false,
        },
        gpui::BoxShadow {
            color: base.opacity(key).into(),
            offset: point(px(0.), px(4.)),
            blur_radius: px(12.),
            spread_radius: px(-2.),
            inset: false,
        },
    ]
}

fn popover_shadow(theme: ResolvedTheme) -> Vec<gpui::BoxShadow> {
    let base = gpui::rgb(0x000a_0a0a);
    let (ambient, key) = if theme.dark {
        (0.38, 0.24)
    } else {
        (0.12, 0.06)
    };
    vec![
        gpui::BoxShadow {
            color: base.opacity(ambient).into(),
            offset: point(px(0.), px(8.)),
            blur_radius: px(24.),
            spread_radius: px(-4.),
            inset: false,
        },
        gpui::BoxShadow {
            color: base.opacity(key).into(),
            offset: point(px(0.), px(2.)),
            blur_radius: px(6.),
            spread_radius: px(-1.),
            inset: false,
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseReason {
    Escape,
    Outside,
    AnchorRemoved,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OverlayEvent {
    CloseRequested {
        scope: SharedString,
        reason: CloseReason,
    },
}
