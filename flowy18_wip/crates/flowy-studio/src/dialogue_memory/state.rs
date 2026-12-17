//! State types, overlay identifiers, and outward events for
//! [`super::DialogueMemoryController`].

use flowy_composer::{MemoryPreviewDraft, MemoryPreviewToken};
use flowy_memory::PreviewItemStatus;

pub const MATTER_SWITCH_CONFIRM_SCOPE: &str = "matter-switch-confirm";
pub const MATTER_SELECTOR_ANCHOR_ID: &str = "chat-matter-selector-trigger";
pub const MATTER_SELECTOR_POPOVER_ID: &str = "chat-matter-selector-popover";
pub const MEMORY_PICKER_ANCHOR_ID: &str = "composer-memory-trigger";
pub const MEMORY_PICKER_POPOVER_ID: &str = "composer-memory-picker-popover";

/// Monotonic context fence stamping every async memory read, verification, and
/// matter-binding callback so stale replies drop cleanly.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ContextFence {
    pub(super) session_id: Option<String>,
    pub(super) matter_id: Option<String>,
    pub(super) service_epoch: u64,
    pub(super) route_revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum LoadPhase {
    #[default]
    Idle,
    Loading,
    Ready,
    Error(&'static str),
}

/// Pending confirmation state when switching or clearing a session's bound
/// matter while one or more local memory preview items are selected.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MatterSwitchConfirm {
    pub(super) session_id: String,
    pub(super) target_matter_id: Option<String>,
    pub(super) target_name: Option<String>,
    pub(super) selected_count: usize,
}

/// Queued or in-flight local memory preview selection awaiting full-body
/// verification from `MemoryService`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct PendingSelection {
    pub(super) seq: u64,
    pub(super) item_id: String,
    pub(super) row_rev: i64,
    pub(super) scope_label: String,
    pub(super) is_matter_scoped: bool,
    pub(super) retry: u8,
}

/// Outward side effects emitted by [`super::DialogueMemoryController`] to
/// `StudioPanel`.
#[derive(Clone, Debug)]
pub enum DialogueMemoryEvent {
    AddPreviewItem {
        seq: u64,
        draft: MemoryPreviewDraft,
    },
    RemovePreviewItem(String),
    ClearPreview,
    ApplyRevalidation {
        checked: Vec<MemoryPreviewToken>,
        resolutions: Vec<PreviewItemStatus>,
    },
    RequestRevalidate,
    NewChat,
    OpenMemoryManagement,
    ClosePopovers,
    SessionMatterChanged,
    ConsumeIsolatedQaTokens(Vec<MemoryPreviewToken>),
}
