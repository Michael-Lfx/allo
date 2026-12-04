//! Right-side workbench drawer decomposed by responsibility:
//! shell & motion container, tab strip & deck state, calm Workbench Hub,
//! inline file preview, single-slot work inspector, and turn-grouped execution steps.

pub mod diagnostics;
pub mod execution_steps;
pub mod file_preview;
pub mod hub_view;
pub mod shell;
pub mod tab_bar;
pub mod work_inspector;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub use execution_steps::{StepKind, collect_step_turns};
#[cfg(test)]
pub use file_preview::{
    MAX_DRAWER_TEXT_BYTES, PaginatedDocumentKind, load_file_preview,
};
pub use file_preview::{
    PreviewBody, PreviewMode, PreviewState, format_file_size,
    load_file_preview_with_fingerprint, probe_file_fingerprint,
};
pub use hub_view::{FileIndexStatus, probe_file_index_status};
#[cfg(test)]
pub use shell::compute_drawer_width;
pub use shell::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverablesFilterMode,
    DeliverablesSource, clamp_drawer_preferred, compute_drawer_width_expanded,
    short_parent_path,
};
pub use tab_bar::{DRAWER_EXPANDED_MAX_W, DrawerTabDeck, DrawerTabId};
pub use work_inspector::InspectedWork;
#[cfg(test)]
pub use work_inspector::InspectorBadgeInput;
