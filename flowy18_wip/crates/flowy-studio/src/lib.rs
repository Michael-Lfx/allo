//! Studio workspace Entity: home / chat / board.

mod ai_hardware;
pub use ai_hardware::AiHardwareView;

mod automation;
mod automation_manager;
pub use automation_manager::{
    AutomationManagerView, AutomationPage, AutomationUiAction, AutomationView,
    ConversationAutomation,
};
mod board_projection;
mod chat;
mod composer_state;
mod conversation_automations_popover;
mod diagnostics_cache;
mod dialogue_memory;
mod drawer;
mod feed;
mod global_status;
mod history;
mod home;
mod menus;
mod model_popovers;
mod motion;
mod panel;
mod pending_card;
mod permission_marker;
mod popover_layout;
mod router_works;
pub(crate) mod selectable;
mod snapshot_coordinator;
mod starter;
mod studio_top_bar;
#[cfg(test)]
mod test_support;
mod types;
mod work_action_runner;
mod work_stage;
mod workspace_availability;
mod workspace_picker;

use flowy_board as board;
use flowy_composer as composer;
use flowy_composer::{context_chips, media, quote};
use flowy_library as library;
use flowy_library::markdown;
pub use flowy_studio_ports as ports;
pub use flowy_studio_ports::workspaces;
use flowy_studio_ports::{credits, file_kind};

pub use board_projection::{
    StudioReadSnapshot, StudioSessionSnapshot, open_safe_local_file,
};
pub use flowy_composer::{
    KnowledgeMentionSeed, OpusMentionSeed, SubmitComposer,
    stage_composer_image_bytes,
};
pub use flowy_studio_ports::{
    AttentionNavTarget, LocalFilePreviewRequest, ScopeConfirmProjection,
    ScopeConfirmTarget, ScopeReversibilityBadge, SkillChip,
    StaleAttentionNotice, UndoTargetSummary, VerifyCheckState,
    VerifyCheckSummary, VerifyReportFreshness, VerifySummaryProjection,
    WorkBoardSnapshot,
};
pub use panel::{
    StudioConfig, StudioEvent, StudioPanel, StudioSurface, TierPick, TierView,
    TurnUsageSyncItem, TurnUsageSyncPriority, TurnUsageSyncRequest,
};
pub use popover_layout::render_notice_banner;
pub use workspaces::{RecentWorkspace, WorkspaceError};

pub use credits::{
    AutoCheckinState, BillingMode, BoardCreditsSnapshot, CheckinDayEntry,
    ConsumptionDim, ConsumptionPoint, ConsumptionSeries, CreditsViewState,
    LedgerEntry, LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot,
    RemoteLoadState, TurnCallEntry, TurnCreditsUsage, UsageBucketSummary,
    UsageByTypeSnapshot, UsageTypeSummary, grouped as grouped_credits,
};
pub use feed::{
    VerifySummaryBanner, VerifyUndoCallback, sanitize_user_facing_bubble,
    sanitize_user_facing_summary,
};
pub use pending_card::{ScopeConfirmCallback, ScopeConfirmCard};
pub use router_works::{
    TaskDrawerCloseCallback, UiWindowCallback, work_row_badge_key,
};

/// Shared maximum stage width for the Home hero, composer, starters, and chat stream.
pub(crate) const STAGE_MAX_W: f32 = 760.;
