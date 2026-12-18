//! Public Studio surface, tier, configuration, popover, and event types.

use std::path::PathBuf;

use flowy_agent::{LlmConfig, Model, Plan};
use flowy_i18n::I18n;
pub use flowy_studio_ports::LocalFilePreviewRequest;

/// Which workspace surface the panel should show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioSurface {
    Home,
    Chat,
    Board,
}

/// One rendered tier row.
///
/// Built by `flowy-app` from the local tier directory plus the current
/// catalog/entitlement, so the menu never inspects raw model ids or account
/// data itself. Labels are resolved from the row's tier at render time so a
/// locale switch is reflected immediately.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TierView {
    pub tier: Model,
    pub pro_badge: bool,
    pub locked: bool,
    pub unavailable: bool,
    pub selected: bool,
    /// Herdsman wire model name. Empty for cloud tiers and the developer engine.
    pub local_model: Option<String>,
    /// Overrides the tier's localized name when the row is one local model.
    pub title: Option<String>,
    /// Overrides the tier's localized detail line.
    pub subtitle: Option<String>,
}

impl TierView {
    /// Cloud or developer row before the host fills a Herdsman name.
    #[must_use]
    pub const fn blank() -> Self {
        Self {
            tier: Model::Lite,
            pro_badge: false,
            locked: false,
            unavailable: false,
            selected: false,
            local_model: None,
            title: None,
            subtitle: None,
        }
    }
}

/// A row the user activated in the model menu.
#[derive(Clone, Debug)]
pub struct TierPick {
    pub tier: Model,
    pub local_model: Option<String>,
}

/// Priority tier for cloud per-turn credit attribution lookups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnUsageSyncPriority {
    /// Current Single-Session Board, newly settled turn, or explicit row click.
    Foreground,
    /// Global Board historical backfill (strictly preempted by `Foreground`).
    Background,
}

/// One tracked turn candidate queued for `/credits/usageByTurn` reconciliation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnUsageSyncItem {
    pub turn_id: String,
    pub is_active: bool,
    pub observed_llm_calls: usize,
    pub is_aborted_or_errored: bool,
    pub force_refresh: bool,
}

/// Declarative intent emitted by `StudioPanel` asking the host billing runtime
/// to synchronize one or more tracked turns against local store + cloud API.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnUsageSyncRequest {
    pub priority: TurnUsageSyncPriority,
    pub retry_failed: bool,
    pub items: Vec<TurnUsageSyncItem>,
}

#[derive(Clone, Debug)]
pub enum StudioEvent {
    Notice(Option<&'static str>),
    Automation(Box<crate::AutomationUiAction>),
    ModelChanged {
        model: Model,
        plan: Plan,
        model_info_version: String,
    },
    TierSelected(TierPick),
    RefreshModels,
    /// Background agent engine finished initial load; host may now reconcile
    /// persisted state (such as post-baseline notifications).
    Initialized,
    SessionsChanged,
    SkillsChanged,
    /// A turn reached a terminal state; credit balance may have changed.
    TurnFinished,
    TurnFailed,
    PendingCardRaised {
        session_id: String,
        card_id: String,
    },
    /// A root conversation (foreground or background) settled with a completed result.
    SessionResultSettled(flowy_agent::SettledSessionResult),
    /// The user explicitly opened a root conversation in Studio.
    SessionOpened(String),
    ArtifactsChanged,
    PreviewArtifact(String),
    PreviewLocalFile(LocalFilePreviewRequest),
    SaveArtifact(String),
    LocateArtifactSource {
        session_id: String,
        artifact_id: String,
    },
    /// Requests the host to open the OS folder picker and bind the selected
    /// local directory to the current Home draft task.
    PickDraftWorkspace,
    DrawerWidthChanged(f32),
    /// Requests the host's unified session context menu at an explicit pointer
    /// position (right-click on Progress Board session rows).
    OpenSessionMenu {
        session_id: String,
        position: gpui::Point<gpui::Pixels>,
    },
    /// Requests the host to toggle the unified session context menu anchored
    /// to a measured `anchor_trigger` button on a Progress Board session row.
    ToggleSessionMenu {
        session_id: String,
        anchor_id: String,
    },
    /// Requests a refresh of Progress Board cloud billing snapshots.
    RefreshBoardCredits {
        dim: crate::ConsumptionDim,
        month: String,
    },
    /// Explicitly retries the automatic daily check-in for a Flowy JWT user.
    RetryDailyCheckin,
    /// Synchronizes one or more tracked turns against local `TurnUsageStore`
    /// and `GET /credits/usageByTurn` using bounded priority scheduling.
    SyncTurnUsage(TurnUsageSyncRequest),
    /// Forwards shell navigation button clicks from the embedded top bar to the host shell.
    ShellNav(flowy_ui::ShellNavCommand),
    /// User-triggered CAS/WAL undo request forwarded from [`crate::VerifySummaryBanner`].
    UndoVerifiedMutation {
        session_id: String,
        run_id: String,
        task_id: String,
        target_wal_seq: u64,
    },
    /// Requests the host shell to open the shared local Memory Management page.
    OpenMemoryManagement,
    /// Requests the host shell to navigate to the Artifact Library section.
    OpenLibrary,
    /// Requests the host shell to open the reused Create Memory modal from a user bubble.
    /// `None` means the message lacks live direct-submission provenance (blank manual form only).
    SaveMessageAsMemory(Option<flowy_agent::VerifiedDirectUserMessage>),
}

/// Domain inputs used when constructing a workspace. Window UI services are supplied separately.
pub struct StudioConfig {
    pub product: &'static str,
    pub i18n: I18n,
    pub model: Model,
    pub plan: Plan,
    pub model_info_version: String,
    pub model_info_open: bool,
    pub store_root: PathBuf,
    pub llm: LlmConfig,
    pub drawer_width: f32,
}

impl std::fmt::Debug for StudioConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StudioConfig")
            .field("product", &self.product)
            .field("model", &self.model)
            .field("plan", &self.plan)
            .finish_non_exhaustive()
    }
}

/// Mutually exclusive transient popover open on Studio workspace.
///
/// Encoding popovers as a single enum guarantees two cockpit menus can never
/// overlap visually or drift out of sync with `OverlayHost`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivePopover {
    #[default]
    None,
    ModelInfo,
    ModelMenu,
    BgTasks,
    EnvStatus,
    AddMenu,
    WorkspacePicker,
    Credits,
    StopTasks,
    /// The scheduled-task list of the open conversation.
    Automations,
    /// Progress Board scope selector dropdown (`全部总览` / per-session).
    BoardScope,
    /// Drawer `+` menu for opening dynamic views (`Steps` / `Trace`).
    DrawerAddTab,
    /// Diagnostics tab top-bar copy popover (`复制当前筛选 JSONL` / `复制诊断摘要`).
    DrawerDiagCopy,
    /// Chat header root-session local memory matter selector popover.
    MatterSelector,
    /// Composer searchable local dialogue memory picker popover (`选择记忆`).
    MemoryPicker,
    /// Composer session permission-mode capsule menu.
    PermissionMode,
    /// Confirmation before escalating the active root session to full access.
    FullAccessConfirm,
}

impl ActivePopover {
    #[must_use]
    pub const fn scope(self) -> Option<&'static str> {
        match self {
            // Closed state and information-only Credits hover card must not
            // claim popup focus scope (prevents hover focus theft).
            Self::None | Self::Credits => None,
            Self::ModelMenu => Some("model-list"),
            Self::ModelInfo => Some("model-info"),
            Self::AddMenu => Some("composer-add-menu"),
            Self::WorkspacePicker => Some("composer-workspace-picker"),
            Self::EnvStatus => Some("env-status-popover"),
            Self::BgTasks => Some("bg-tasks-popover"),
            Self::StopTasks => Some("stop-tasks-popover"),
            Self::Automations => Some("conversation-automations-popover"),
            Self::BoardScope => Some("board-scope-menu"),
            Self::DrawerAddTab => Some("drawer-add-tab-menu"),
            Self::DrawerDiagCopy => Some("drawer-diag-copy-menu"),
            Self::MatterSelector => {
                Some(crate::dialogue_memory::MATTER_SELECTOR_POPOVER_ID)
            }
            Self::MemoryPicker => {
                Some(crate::dialogue_memory::MEMORY_PICKER_POPOVER_ID)
            }
            Self::PermissionMode => Some("permission-mode-menu"),
            Self::FullAccessConfirm => Some("full-access-confirm"),
        }
    }
}
