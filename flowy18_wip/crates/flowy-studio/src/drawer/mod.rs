//! Right-side workbench drawer decomposed by responsibility:
//! standalone `WorkbenchDrawer` entity, shell & motion container, tab strip &
//! deck state, calm Workbench Hub, inline file preview, single-slot work
//! inspector, turn-grouped execution steps, and diagnostics sub-views.

pub mod diag_view;
pub mod file_preview;
pub mod hub;
pub mod inspector;
pub mod preview_view;
pub mod shell_view;
pub mod steps_view;
pub mod tab_bar_view;
pub mod workbench;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use file_preview::{
    MAX_DRAWER_TEXT_BYTES, PaginatedDocumentKind, load_file_preview,
};
pub use file_preview::{
    PreviewBody, PreviewMode, PreviewState, format_file_size,
    load_file_preview_with_fingerprint, probe_file_fingerprint,
};
pub use hub::{
    DrawerHubLabels, DrawerScope, FileIndexStatus, PreviewKeepTarget,
    PreviewSourceMeta, WorkDrawerScope, probe_file_index_status,
};
pub use inspector::InspectedWork;
#[cfg(test)]
pub use inspector::InspectorBadgeInput;
#[cfg(test)]
pub use shell_view::compute_drawer_width;
pub use shell_view::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverablesFilterMode,
    DeliverablesSource, clamp_drawer_preferred, compute_drawer_width_expanded,
    short_parent_path, should_drawer_overlay,
};
#[cfg(test)]
pub use steps_view::{StepKind, collect_step_turns};
pub use tab_bar_view::{DRAWER_EXPANDED_MAX_W, DrawerTabDeck, DrawerTabId};
pub use workbench::{DrawerEvent, DrawerHostSnapshot, WorkbenchDrawer};
