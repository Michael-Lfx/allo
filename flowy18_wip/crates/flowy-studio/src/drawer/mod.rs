//! Right-side result drawer (product "drawer"): files / processes / debugging
//! and the associated preview within each tab.

pub(crate) mod preview;
pub(crate) mod steps;
pub(crate) mod workbench;

pub(crate) use preview::{
    PreviewBody, PreviewMode, PreviewState, format_file_size, load_file_preview,
};
pub use workbench::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverableScope,
    DeliverablesViewScope, DrawerTab, InspectedWork, clamp_drawer_preferred,
    short_parent_path,
};
