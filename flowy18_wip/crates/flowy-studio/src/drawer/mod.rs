//! Right-side result drawer (product "drawer"): files / processes / debugging
//! and the associated preview within each tab.

pub mod preview;
pub mod steps;
pub mod workbench;

pub use preview::{
    PreviewBody, PreviewMode, PreviewState, format_file_size, load_file_preview,
};
pub use workbench::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverableScope,
    DeliverablesViewScope, DrawerTab, InspectedWork, clamp_drawer_preferred,
    short_parent_path,
};
