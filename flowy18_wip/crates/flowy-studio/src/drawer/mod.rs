//! Right-side result drawer (product "drawer"): files / processes / debugging
//! and the associated preview within each tab.

pub mod preview;
pub mod steps;
pub mod top_bar;
pub mod workbench;

pub use preview::{
    PreviewBody, PreviewMode, PreviewState, format_file_size, load_file_preview,
};
pub(crate) use top_bar::DRAWER_EXPANDED_MAX_W;
pub use top_bar::{DrawerTabDeck, DrawerTabId};
pub use workbench::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverableScope,
    DeliverablesViewScope, InspectedWork, clamp_drawer_preferred,
    compute_drawer_width_expanded, short_parent_path,
};
