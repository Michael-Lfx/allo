mod drawer;
mod init;
mod nav;
mod pump;
#[cfg(test)]
pub use pump::extract_sent_prompt_history;
mod render;
mod submit;

use crate::composer::ComposerView;
use crate::drawer::PreviewState;
use crate::feed::{ChatFeed, WorkingIndicator};
use flowy_agent::{
    AgentHandle, LlmConfig, Model, Plan, ProviderCatalog, ReceiptState,
};
use flowy_i18n::I18n;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{Entity, EventEmitter, Task};
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};

/// Which workspace surface the panel should show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StudioSurface {
    Home,
    Chat,
    Board,
    Automation,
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
}

/// Structured request to open a local file in the modal Lightbox preview.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFilePreviewRequest {
    pub path: String,
    pub display_name: Option<String>,
    /// True when opened from a sent bubble or drawer preview (safe to send
    /// into composer); false when opened from the composer attachment tray.
    pub allow_send_to_composer: bool,
}

impl LocalFilePreviewRequest {
    #[must_use]
    pub fn new(path: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            display_name: None,
            allow_send_to_composer: true,
        }
    }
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
    TierSelected(Model),
    RefreshModels,
    /// Background agent engine finished initial load; host may now reconcile
    /// persisted state (such as post-baseline notifications).
    Initialized,
    SessionsChanged,
    SkillsChanged,
    /// A turn reached a terminal state; credit balance may have changed.
    TurnFinished,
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
    /// Fetches per-turn cloud credit usage (`GET /credits/usageByTurn`) for one turn.
    FetchTurnUsage {
        turn_id: String,
    },
    /// Forwards shell navigation button clicks from the embedded top bar to the host shell.
    ShellNav(flowy_ui::ShellNavCommand),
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

/// A failed or waiting turn keeps its localized status line visible until resolved.
const fn working_line_visible(status: &flowy_agent::TurnStatus) -> bool {
    status.is_busy()
        || matches!(
            status,
            flowy_agent::TurnStatus::WaitingForUser
                | flowy_agent::TurnStatus::Error { .. }
                | flowy_agent::TurnStatus::DeliveryFailed
        )
}

enum PendingComposerInput {
    LocalFiles(Vec<PathBuf>),
    StagedAttachment(flowy_agent::AttachmentReference),
    DeliverableRef {
        artifact_id: String,
        display_name: String,
    },
}

/// Sub-page displayed inside the unified `+` composer popover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AddMenuPage {
    #[default]
    Root,
    Skills,
}

/// Mutually exclusive transient popover open on [`StudioPanel`].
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
        }
    }
}

pub struct StudioPanel {
    pub ui: UiContext,
    pub theme: ResolvedTheme,
    pub prompt: Entity<gpui_kit::base::input::TextareaState>,
    pub(crate) feed: Entity<ChatFeed>,
    pub(crate) composer: Entity<ComposerView>,
    pub(crate) thumbnails: Entity<crate::media::ImageThumbnailCache>,
    /// Messages the host took responsibility for but has not run yet.
    ///
    /// Backed by the acceptance journal, not by this field: it is re-read from
    /// disk, so a restart still shows what was accepted.
    pub(crate) pending_receipts: Vec<flowy_agent::AcceptedMessage>,
    /// All non-terminal acceptance receipts (`Queued`, `Running`, `Retrying`,
    /// `Quarantined`, `Dead`) projected directly from
    /// `AgentHandle::visible_acceptances()`, surviving restarts cleanly.
    pub(crate) visible_receipts:
        Vec<(flowy_agent::AcceptedMessage, ReceiptState)>,
    /// Receipt IDs whose current alert was explicitly dismissed (`不再提醒`),
    /// cached from `AgentHandle::dismissed_receipt_ids()` for consistent queue
    /// and board surfacing without mutating durable journal history.
    pub(crate) dismissed_receipt_ids: std::collections::HashSet<String>,
    /// Receipts currently being requeued via `CardAction::RetryDeadReceipt`.
    pub(crate) retrying_receipts: std::collections::HashSet<String>,
    /// Verification report IDs currently executing `CardAction::OverrideDeliver`
    /// on a background worker (prevents double-click re-entry).
    pub(crate) overriding_reports: std::collections::HashSet<String>,
    /// Multi-select object ids ticked per `(session_id, card_id)`.
    pub(crate) pending_card_selected:
        std::collections::HashMap<(String, String), Vec<String>>,
    /// `(session_id, card_id)` keys currently resolving via `CardAction::ResolveCard`.
    pub(crate) resolving_cards: std::collections::HashSet<(String, String)>,
    /// Card ID focused from a status pill, board, or background-task click.
    pub(crate) pending_card_focus: Option<String>,
    /// Persisted scroll handle for `pending-cards-stack` so overflowing target cards scroll into view.
    pub(crate) pending_cards_scroll: gpui::ScrollHandle,
    /// Per-card focus handles keyed by `card_id` for keyboard + UIA targeting.
    pub(crate) pending_card_focus_handles:
        std::collections::HashMap<String, gpui::FocusHandle>,
    /// Card ID awaiting scroll alignment once `pending-cards-stack` mounts.
    pub(crate) pending_card_scroll_target: Option<String>,
    /// Card ID awaiting keyboard focus once scrolled into viewport.
    pub(crate) pending_card_focus_target: Option<String>,
    /// Active (undismissed) unified attention items for the active conversation.
    pub(crate) active_attentions: Vec<flowy_agent::AttentionItem>,
    /// Snapshot of active unified attention items across all conversations (`root_session_id` -> items).
    pub(crate) all_attentions_map:
        std::collections::HashMap<String, Vec<flowy_agent::AttentionItem>>,
    /// Event keys currently executing `dismiss_attention` to guard repeat clicks.
    pub(crate) dismissing_attentions: std::collections::HashSet<String>,
    /// Cardless/stale target explanation banner when a clicked card/task is no longer actionable.
    pub(crate) stale_attention_notice:
        Option<crate::work_actions::StaleAttentionNotice>,
    /// Event keys whose cardless `查看原因` details are expanded inline.
    pub(crate) expanded_reason_keys: std::collections::HashSet<String>,
    _composer_sub: gpui::Subscription,
    _feed_sub: gpui::Subscription,
    _open_attention_sub: gpui::Subscription,
    _reveal_sub: gpui::Subscription,
    _deliverables_sub: gpui::Subscription,
    _artifact_sub: gpui::Subscription,
    _inspect_sub: gpui::Subscription,
    _bubble_chip_sub: gpui::Subscription,
    _preview_local_sub: gpui::Subscription,
    _feed_notice_sub: gpui::Subscription,
    _retry_auto_sub: gpui::Subscription,
    _working_sub: gpui::Subscription,
    submission: Option<u128>,
    pub(crate) submission_pending: bool,
    submission_generation: u64,
    pub(crate) submission_stop: Option<Arc<AtomicBool>>,
    /// Session whose durable delivery marker is currently being retried.
    pub(crate) retrying_delivery: Option<String>,
    pub(crate) working: Entity<WorkingIndicator>,
    pub(crate) status: flowy_agent::TurnStatus,
    last_elapsed: Option<u64>,
    /// Set once the agent reports its first `Initialized` update.
    initialized: bool,
    /// Throttles the level-triggered drain check in the pump.
    last_drain_check: Option<std::time::Instant>,
    _theme_sub: gpui::Subscription,
    _overlay_sub: gpui::Subscription,
    pub recent_workspaces: Vec<crate::workspaces::RecentWorkspace>,
    pub draft_workspace: Option<PathBuf>,
    recent_workspace_store_failed: bool,
    pub(crate) active_workspace_status: Option<(String, bool)>,
    pub(crate) recent_workspace_unavailable: std::collections::HashSet<String>,
    pub agent: AgentHandle,
    pub credits: crate::CreditsViewState,
    pub board_credits: crate::BoardCreditsSnapshot,
    pub(crate) popover: ActivePopover,
    pub(crate) add_menu_page: AddMenuPage,
    pub(crate) credits_close: Option<Task<()>>,
    pub(crate) board_snapshot: crate::ports::WorkBoardSnapshot,
    /// Event-driven cached Router child-Works / background-tasks snapshot so
    /// `Render::render` never scans `AgentHandle` locks per frame.
    pub(crate) popover_works: crate::router_works::PopoverWorksSnapshot,
    pub(crate) local_env: crate::ports::LocalEnvSnapshot,
    pub(crate) workspace_width_px: f32,
    pub(crate) workspace_height_px: f32,
    pub(crate) board_state: crate::board::BoardState,
    pub(crate) trace_filter: crate::board::TraceFilter,
    /// Dirty-cached redacted traces for the currently open Trace modal so
    /// `Render::render` never touches kernel journal files on disk.
    pub(crate) cached_trace:
        Option<(String, Vec<crate::ports::RedactedTraceEntry>)>,
    /// Dirty-cached structured Diagnostics spans (`None` whenever neither
    /// `DrawerTabId::Diagnostics` nor `BoardModal::AgentTrace` is open).
    pub(crate) cached_diagnostics:
        Option<(String, Vec<crate::ports::InvocationSpan>)>,
    /// Dirty-cached per-agent context reports for the active conversation
    /// (refreshed only on snapshot/session updates, zero render allocations).
    pub(crate) cached_active_context_reports: Option<(
        String,
        Vec<crate::board::context_report::AgentContextReport>,
    )>,
    /// Last lock-free `AgentHandle::telemetry_revision()` observed when
    /// refreshing `cached_active_context_reports` so the composer context ring
    /// stays fresh mid-turn even while the right drawer is closed.
    pub(crate) last_context_telemetry_revision: u64,
    pub(crate) diagnostics_sub_view: crate::ports::DiagnosticsSubView,
    pub(crate) diagnostics_session_id: Option<String>,
    pub(crate) diagnostics_context_agent: String,
    pub(crate) diagnostics_expanded_turns: std::collections::HashSet<usize>,
    pub(crate) diagnostics_closing_turn: Option<usize>,
    diagnostics_closing_turn_task: Option<Task<()>>,
    pub(crate) diagnostics_expanded_spans: std::collections::HashSet<String>,
    pub(crate) diagnostics_closing_span: Option<String>,
    diagnostics_closing_span_task: Option<Task<()>>,
    pub(crate) diagnostics_expanded_ctx_cats: std::collections::HashSet<String>,
    pub(crate) diagnostics_focused_span_id: Option<String>,
    pub(crate) diagnostics_copied_key: Option<(String, u64)>,
    diagnostics_copy_epoch: u64,
    diagnostics_copy_task: Option<Task<()>>,
    /// Structural fingerprint of the last `sync_drawer_files` diagnostics
    /// refresh so streaming text deltas stay 0-mutex / 120fps.
    pub(crate) diagnostics_sync_stamp: Option<DiagnosticsSyncStamp>,
    pub(crate) drawer_deck: crate::drawer::DrawerTabDeck,
    pub(crate) drawer_tab_scroll: gpui::ScrollHandle,
    pub(crate) drawer_open: bool,
    pub(crate) drawer_expanded: bool,
    /// Monotonic transition epoch incremented ONLY on genuine drawer tab changes
    /// so background syncs never replay tab slide animations.
    pub(crate) drawer_tab_epoch: u64,
    /// Horizontal slide direction (`+1.0` rightward / new tab, `-1.0` leftward / close).
    pub(crate) drawer_tab_dir: f32,
    /// Monotonic spring key bumped when manual resize ends so width does not
    /// spring back to a pre-drag value after releasing the handle.
    pub(crate) drawer_width_spring_epoch: u64,
    /// Whether the Hub Deliverables overflow section (`> 4` items) is expanded.
    pub(crate) drawer_files_expanded: bool,
    /// Whether the Hub Collaborative Works overflow section (`> 3` items) is expanded.
    pub(crate) drawer_works_expanded: bool,
    /// Live search filter input for the pinned Hub tab.
    pub(crate) drawer_search: Entity<gpui_kit::base::input::InputState>,
    _drawer_search_sub: gpui::Subscription,
    /// Deferred clear flag applied on the next render pass when reset outside a `Window`.
    drawer_search_pending_clear: bool,
    pub(crate) installed_skills: Vec<crate::ports::SkillChip>,
    pub(crate) home_sparkle_epoch: u64,
    pub(crate) home_greeting_epoch: u64,
    pub(crate) home_sparkle_clicks: u8,
    pub(crate) starter_confirm: Option<usize>,
    pub(crate) home_recovery_available: bool,
    pending_composer_inputs: Vec<PendingComposerInput>,
    pending_composer_focus: bool,
    /// Event-driven cached `@` mention seeds so `Render::render` never scans
    /// `AgentHandle::list_sessions()` or clones feed artifacts per frame.
    pub(crate) cached_mention_deliverables:
        Vec<crate::composer::DeliverableMentionSeed>,
    pub(crate) cached_mention_threads: Vec<crate::composer::ThreadMentionSeed>,
    pub(crate) knowledge_catalog:
        std::sync::Arc<[crate::composer::KnowledgeMentionSeed]>,
    /// Event-driven cached per-session sent user prompts (oldest -> newest)
    /// for empty-composer `Up`/`Down` recall (zero per-frame locks/clones).
    cached_sent_prompts: Arc<[String]>,
    cached_sent_prompts_key: Option<(Option<String>, usize, u64)>,
    /// Event-driven cached queued Router follow-ups for the active chat so
    /// `Render::render` never acquires `engine` locks per frame.
    cached_queued_followups: Arc<[crate::composer::QueuedFollowupBannerItem]>,
    pub(crate) board_generation: u64,
    pub(crate) last_board_refresh: Option<std::time::Instant>,
    pub(crate) last_popover_works_refresh: Option<std::time::Instant>,
    last_chat_attention_refresh: Option<std::time::Instant>,
    pub(crate) last_trace_refresh: Option<std::time::Instant>,
    pub tiers: Vec<TierView>,
    pub i18n: I18n,
    pub model: Model,
    pub catalog: ProviderCatalog,
    pub cloud_ready: bool,
    pub catalog_loading: bool,
    pub plan: Plan,
    pub model_info_version: String,
    pub store_root: PathBuf,
    pub product: &'static str,
    pub surface: StudioSurface,
    pub(crate) automation_page: Option<crate::AutomationPage>,
    pub(crate) automation_editor:
        Option<crate::automation_page::DefinitionEditor>,
    pub(crate) automation_confirm: Option<flowy_automation::AutomationId>,
    /// Scheduled tasks of the open conversation, pushed by the host.
    pub(crate) conversation_automations: Vec<crate::ConversationAutomation>,
    pub notice: Option<&'static str>,
    /// Set once the user opens a conversation in this run. Startup initialization
    /// must not pull the app back into the last thread, but a session restored
    /// because the user asked for it should land on Chat.
    pub(crate) session_opened_by_user: bool,
    /// Files the deliverables drawer lists; `None` keeps it empty or closed.
    pub(crate) deliverables: Option<crate::drawer::DeliverablesSource>,
    /// Single background work or queued receipt inspected in the right sheet.
    pub(crate) inspected_work: Option<crate::drawer::InspectedWork>,
    /// Open `WorkInspector` tab payloads keyed by tab id so switching between
    /// tabs preserves inspected works until closed or session switches.
    pub(crate) inspected_work_cache:
        std::collections::HashMap<String, crate::drawer::InspectedWork>,
    /// Asynchronous rich preview state for the right-hand deliverables drawer.
    pub(crate) preview_state: PreviewState,
    /// Scope filter for Workspace Files inside the Deliverables tab (`Latest` vs `All`).
    pub(crate) deliverables_view_scope: crate::drawer::DeliverablesFilterMode,
    pub(crate) drawer_width: f32,
    pub(crate) drawer_resize: Option<flowy_ui::PanelResizeDrag>,
    /// Background-probed local file health (`Available` / `MissingOrMoved`) keyed by canonical path.
    pub(crate) deliverable_statuses:
        std::collections::HashMap<String, crate::drawer::FileIndexStatus>,
    drawer_meta_generation: u64,
    drawer_meta_task: Option<Task<()>>,
    /// Per-session overrides flipping default expand state for step turn groups.
    pub(crate) step_turn_toggled:
        std::collections::HashMap<String, std::collections::HashSet<usize>>,
    /// Most recently collapsed `(session_id, turn_ix)` kept mounted solely while
    /// its collapse animation runs so collapsed historical turns stay O(1).
    pub(crate) closing_step_turn: Option<(String, usize)>,
    closing_step_turn_task: Option<Task<()>>,
    /// Expanded individual step detail cards inside the Steps tab.
    pub(crate) expanded_step_items: std::collections::HashSet<String>,
    /// Most recently collapsed step `item_id` kept mounted solely while its
    /// collapse animation runs so collapsed steps skip detail construction.
    pub(crate) closing_step_item: Option<String>,
    closing_step_item_task: Option<Task<()>>,
    pub(crate) drawer_step_copied: Option<(String, u64)>,
    drawer_step_copy_epoch: u64,
    drawer_step_copy_task: Option<Task<()>>,
    /// Mirrors shell navigation state (dock visibility + back/forward).
    pub(crate) shell_nav: flowy_ui::ShellNavState,
    /// When true, the outer host renders `Credits` and `EnvStatus` popovers at
    /// the window root instead of inside `StudioPanel::workspace`.
    pub(crate) host_owns_global_popovers: bool,
    /// Composer drafts keyed by session, so switching tasks does not leak text.
    drafts: std::collections::HashMap<String, String>,
    /// Single active WeChat-style reply quote shown above the composer.
    pub(crate) active_quote: Option<crate::quote::ActiveQuote>,
    /// Explicit task-card revision target pinning the next prompt cleanly.
    pub(crate) revision_target: Option<crate::composer::ActiveRevisionTarget>,
    /// Session id that `active_quote` currently belongs to (`None` for Home draft).
    quote_session: Option<String>,
    /// Per-session quoted reply drafts so switching tasks keeps quotes isolated.
    draft_quotes: std::collections::HashMap<String, crate::quote::ActiveQuote>,
    _quote_sub: gpui::Subscription,
    /// Prompt text waiting for the next render, which is the first point after
    /// most callers where a `Window` is available to install it.
    prompt_pending: Option<String>,
    /// Rich prompt content (including inline tokens) waiting for the next render.
    prompt_pending_content: Option<flowy_ui::InputContent>,
    _prompt_sub: gpui::Subscription,
    pump: Option<Task<()>>,
}

pub type DiagnosticsSyncStamp = (
    String,
    usize,
    usize,
    usize,
    usize,
    std::mem::Discriminant<flowy_agent::TurnStatus>,
    u64,
);

impl std::fmt::Debug for StudioPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StudioPanel")
            .field("surface", &self.surface)
            .field("model", &self.model)
            .field("plan", &self.plan)
            .field("status", &self.status)
            .field("theme", &self.theme)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<StudioEvent> for StudioPanel {}

fn prompt_accessibility(
    i18n: &I18n,
) -> gpui_kit::base::input::InputAccessibility {
    let label = gpui::SharedString::from(i18n.t("chat.do_anything"));
    gpui_kit::base::input::InputAccessibility::new(Some(
        gpui::Role::MultilineTextInput,
    ))
    .with_label(Some(label.clone()))
    .with_placeholder(Some(label))
    .with_accessibility_id(Some("chat-prompt".into()))
}

#[cfg(test)]
use crate::feed::OpenDeliverables;
#[cfg(test)]
use gpui::{AppContext, Context, Window};
#[cfg(test)]
use std::time::Duration;
#[cfg(test)]
mod tests;
