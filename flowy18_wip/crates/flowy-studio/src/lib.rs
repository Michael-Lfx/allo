//! Studio workspace Entity: home / chat / automation.

mod automation;
mod automation_page;
pub use automation_page::{
    AutomationPage, AutomationUiAction, AutomationView, ConversationAutomation,
};
mod board;
mod chat;
mod composer;
mod context_chips;
mod credits;
mod drawer;
mod feed;
mod file_kind;
mod history;
mod home;
pub mod library;
mod markdown;
mod media;
mod menus;
mod motion;
mod panel;
mod pending_card;
pub mod ports;
mod quote;
mod router_works;
pub(crate) mod selectable;
mod starter;
mod studio;
mod studio_top_bar;
#[cfg(test)]
mod test_support;
mod work_actions;
mod workspace_picker;
pub mod workspaces;

pub use composer::{
    KnowledgeMentionSeed, SubmitComposer, stage_composer_image_bytes,
};
pub use panel::{
    LocalFilePreviewRequest, StudioConfig, StudioEvent, StudioPanel,
    StudioSurface, TierView,
};
pub use ports::{SkillChip, WorkBoardSnapshot};
pub use work_actions::{AttentionNavTarget, open_safe_local_file};
pub use workspaces::{RecentWorkspace, WorkspaceError};

pub use credits::{
    AutoCheckinState, BillingMode, BoardCreditsSnapshot, CheckinDayEntry,
    ConsumptionDim, ConsumptionPoint, ConsumptionSeries, CreditsViewState,
    LedgerEntry, LedgerSnapshot, ModelCallEntry, ModelCallsSnapshot,
    RemoteLoadState, TurnCallEntry, TurnCreditsUsage, UsageBucketSummary,
    UsageByTypeSnapshot, UsageTypeSummary, grouped as grouped_credits,
};
pub use feed::{sanitize_user_facing_bubble, sanitize_user_facing_summary};

/// Shared maximum stage width for the Home hero, composer, starters, and chat stream.
pub(crate) const STAGE_MAX_W: f32 = 760.;
