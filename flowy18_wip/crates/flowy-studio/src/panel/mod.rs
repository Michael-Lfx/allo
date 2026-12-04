mod drawer;
mod nav;
mod submit;

use crate::composer::{ComposerEvent, ComposerView};
use crate::drawer::PreviewState;
use crate::feed::{
    ArtifactAction, ChatFeed, OpenAttention, OpenDeliverables, OpenTask,
    QuoteMessage, RevealFile, WorkingIndicator, WorkingIndicatorEvent,
};
use flowy_agent::{
    AgentHandle, LlmConfig, Model, Plan, ProviderCatalog, ReceiptState,
    SessionOrigin,
};
use flowy_i18n::I18n;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AppContext, Context, Entity, EventEmitter, IntoElement, Render, Task,
    Window,
};
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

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
    PreviewLocalFile(String),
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
    pub(crate) pending_picked_files: Vec<PathBuf>,
    /// Event-driven cached `@` mention seeds so `Render::render` never scans
    /// `AgentHandle::list_sessions()` or clones feed artifacts per frame.
    pub(crate) cached_mention_deliverables:
        Vec<crate::composer::DeliverableMentionSeed>,
    pub(crate) cached_mention_threads: Vec<crate::composer::ThreadMentionSeed>,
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

impl StudioPanel {
    pub fn new(
        config: StudioConfig,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new_with_mode(config, ui, false, window, cx)
    }

    pub fn new_background(
        config: StudioConfig,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::new_with_mode(config, ui, true, window, cx)
    }

    fn new_with_mode(
        config: StudioConfig,
        ui: UiContext,
        background: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            store_root = %config.store_root.display(),
            ?config.model,
            ?config.plan,
            "enter"
        );
        let StudioConfig {
            product,
            i18n,
            model,
            plan,
            model_info_version,
            model_info_open,
            store_root,
            llm,
            drawer_width,
        } = config;
        // The placeholder has to be set through the generic setter: the
        // builder form only exists on the single-line state. Without it the
        // composer renders empty and screen readers get no name.
        let prompt_placeholder = i18n.t("chat.do_anything");
        let prompt_a11y = prompt_accessibility(&i18n);
        let prompt = cx.new(|cx| {
            let mut state =
                gpui_kit::base::input::TextareaState::new(window, cx);
            state.set_placeholder(prompt_placeholder, window, cx);
            state.set_accessibility(prompt_a11y);
            state
        });
        let drawer_search =
            cx.new(|cx| gpui_kit::base::input::InputState::new(window, cx));
        let drawer_search_sub = cx.subscribe(
            &drawer_search,
            |panel, _, event: &gpui_kit::base::input::InputEvent, cx| {
                if matches!(event, gpui_kit::base::input::InputEvent::Change) {
                    panel.drawer_search_pending_clear = false;
                    cx.notify();
                }
            },
        );
        let prompt_sub = cx.subscribe(
            &prompt,
            |panel, _, event: &gpui_kit::base::input::InputEvent, cx| {
                match event {
                    gpui_kit::base::input::InputEvent::Focus => {
                        if panel.surface == StudioSurface::Home {
                            panel.bump_home_sparkle(cx);
                        }
                    }
                    gpui_kit::base::input::InputEvent::Change => {
                        panel.starter_confirm = None;
                        if panel.surface == StudioSurface::Home {
                            panel.home_recovery_available = false;
                        }
                        if !panel.submission_pending {
                            panel.submission = None;
                        }
                        if panel.surface != StudioSurface::Chat {
                            cx.notify();
                        }
                    }
                    gpui_kit::base::input::InputEvent::Blur
                    | gpui_kit::base::input::InputEvent::PressEnter {
                        ..
                    } => {
                        if !panel.submission_pending {
                            panel.submission = None;
                        }
                        if panel.surface != StudioSurface::Chat {
                            cx.notify();
                        }
                    }
                }
            },
        );
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            "→ AgentHandle::with_config"
        );
        let agent = if background {
            let handle =
                AgentHandle::with_config_background(store_root.clone(), llm);
            handle.set_autonomous_drain(true);
            handle
        } else {
            AgentHandle::with_config(store_root.clone(), llm)
        };
        if !agent.is_initializing() && agent.active_session_id().is_none() {
            agent.set_workspace_for_new_sessions(None);
            agent.set_origin_for_new_sessions(SessionOrigin::Home);
        }
        // Startup always lands on a fresh task. The previous conversation stays
        // in the sidebar and is reopened on purpose, not by launching.
        let surface = StudioSurface::Home;
        tracing::debug!(
            target: "flowy.boot",
            stage = "StudioPanel::new",
            ?surface,
            "agent ready"
        );
        let theme = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |panel, entity, cx| {
            panel.theme = entity.read(cx).resolved();
            cx.notify();
        });
        let overlay_sub = cx.subscribe(
            &ui.overlays,
            |panel, _, event: &flowy_ui::OverlayEvent, cx| {
                let flowy_ui::OverlayEvent::CloseRequested { scope, .. } =
                    event;
                panel.dismiss_overlay(scope.as_ref(), cx);
            },
        );
        let thumbnails = cx.new(|_| crate::media::ImageThumbnailCache::new());
        let feed = cx.new(|cx| {
            let mut feed = ChatFeed::new(
                ui.clone(),
                i18n.clone(),
                agent.active_session_id(),
                cx,
            );
            feed.share_thumbnail_cache(thumbnails.clone(), cx);
            feed
        });
        let working = cx.new(|cx| WorkingIndicator::new(ui.clone(), cx));
        let working_sub = cx.subscribe(
            &working,
            |panel, _, event: &WorkingIndicatorEvent, cx| match event {
                WorkingIndicatorEvent::RetryDelivery => {
                    panel.retry_delivery(cx);
                }
                WorkingIndicatorEvent::CopyError => {
                    panel.copy_active_turn_error(cx);
                }
                WorkingIndicatorEvent::InspectError => {
                    panel.handle_inspect(
                        crate::ports::InspectRequest::Diagnostics {
                            session_id: None,
                            sub_view: crate::ports::DiagnosticsSubView::Calls,
                            filter: Some(
                                crate::ports::TraceFilter::WarnAndError,
                            ),
                            focus: Some(crate::ports::InspectFocus::TurnError),
                        },
                        cx,
                    );
                }
            },
        );
        let inspect_sub = cx.subscribe(
            &feed,
            |panel, _, req: &crate::ports::InspectRequest, cx| {
                panel.handle_inspect(req.clone(), cx);
            },
        );
        let feed_sub = cx.subscribe(&feed, |panel, _, event: &OpenTask, cx| {
            panel.open_task_target(&event.0, cx);
        });
        let open_attention_sub =
            cx.subscribe(&feed, |panel, _, event: &OpenAttention, cx| {
                panel.open_attention_target(event.0.clone(), cx);
            });
        let quote_sub =
            cx.subscribe(&feed, |panel, _, event: &QuoteMessage, cx| {
                panel.set_active_quote_from_message(event, cx);
            });
        let reveal_sub =
            cx.subscribe(&feed, |panel, _, event: &RevealFile, cx| {
                panel.reveal_file(&event.0, cx);
            });
        let deliverables_sub =
            cx.subscribe(&feed, |panel, _, event: &OpenDeliverables, cx| {
                panel.open_deliverables(event.0.clone(), cx);
            });
        let artifact_sub =
            cx.subscribe(&feed, |panel, _, event: &ArtifactAction, cx| {
                match event {
                    ArtifactAction::Preview(id) => {
                        cx.emit(StudioEvent::PreviewArtifact(id.clone()));
                    }
                    ArtifactAction::SaveAs(id) => {
                        cx.emit(StudioEvent::SaveArtifact(id.clone()));
                    }
                    ArtifactAction::LocateSource {
                        session_id,
                        artifact_id,
                    } => cx.emit(StudioEvent::LocateArtifactSource {
                        session_id: session_id.clone(),
                        artifact_id: artifact_id.clone(),
                    }),
                    ArtifactAction::OverrideDeliver {
                        session_id,
                        report_id,
                        artifact_path,
                    } => {
                        let target = session_id
                            .clone()
                            .or_else(|| panel.agent.active_session_id());
                        if let Some(owner) = target {
                            panel.confirm_override_for_session(
                                &owner,
                                report_id,
                                artifact_path,
                                cx,
                            );
                        } else {
                            panel.emit_notice(Some("chat.publish.context"), cx);
                        }
                    }
                }
            });
        let bubble_chip_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::BubbleChipActivated, cx| {
                panel.handle_context_chip_action(&event.0, cx);
            },
        );
        let preview_local_sub = cx.subscribe(
            &feed,
            |_, _, event: &crate::feed::PreviewLocalFile, cx| {
                cx.emit(StudioEvent::PreviewLocalFile(event.0.clone()));
            },
        );
        let feed_notice_sub = cx.subscribe(
            &feed,
            |panel, _, event: &crate::feed::FeedNotice, cx| {
                panel.emit_notice(Some(event.0), cx);
            },
        );
        let composer = cx.new(|cx| {
            let mut view = ComposerView::new(
                ui.clone(),
                prompt.clone(),
                i18n.clone(),
                model,
                Some(&store_root),
                cx,
            );
            view.share_thumbnail_cache(thumbnails.clone(), cx);
            view
        });
        let composer_sub =
            cx.subscribe(&composer, |panel, _, event: &ComposerEvent, cx| {
                match event {
                    ComposerEvent::Send => {
                        tracing::debug!(
                            target: "flowy.prompt",
                            stage = "ui.composer.Send",
                            "send"
                        );
                        panel.send_prompt(cx);
                    }
                    ComposerEvent::Stop => panel.stop_turn(cx),
                    ComposerEvent::ContinueInNewChat => {
                        let _ = panel.continue_legacy_in_new_chat(cx);
                    }
                    ComposerEvent::ModelMenu => {
                        panel.toggle_popover(ActivePopover::ModelMenu);
                        cx.notify();
                    }
                    ComposerEvent::AddMenu => {
                        panel.toggle_popover(ActivePopover::AddMenu);
                        cx.notify();
                    }
                    ComposerEvent::WorkspaceMenu => {
                        panel.toggle_popover(ActivePopover::WorkspacePicker);
                        cx.notify();
                    }
                    ComposerEvent::ClearWorkspace => {
                        panel.close_all_popovers();
                        panel.bind_default_workspace(cx);
                    }
                    ComposerEvent::SkillLimitReached => {
                        panel.emit_notice(
                            Some("composer.skill_limit_reached"),
                            cx,
                        );
                    }
                    ComposerEvent::Notice(key) => {
                        panel.emit_notice(Some(key), cx);
                    }
                    ComposerEvent::HomeDraftRestored(quote) => {
                        panel.home_recovery_available = false;
                        if let Some(q) = quote {
                            panel.active_quote = Some(q.clone());
                        }
                        cx.notify();
                    }
                    ComposerEvent::HomeDraftDismissed => {
                        panel.home_recovery_available = false;
                        cx.notify();
                    }
                    ComposerEvent::ClearQuote => {
                        panel.active_quote = None;
                        cx.notify();
                    }
                    ComposerEvent::ClearRevisionTarget => {
                        panel.revision_target = None;
                        cx.notify();
                    }
                    ComposerEvent::CloudNotReady => {
                        panel.open_popover(ActivePopover::ModelMenu);
                        panel.emit_notice(
                            Some("notice.model_setup_required"),
                            cx,
                        );
                    }
                    ComposerEvent::NewTask => {
                        panel.new_task(cx);
                    }
                    ComposerEvent::TokenActivated(action) => {
                        panel.handle_context_chip_action(action, cx);
                    }
                    ComposerEvent::PreviewLocalFile(path) => {
                        cx.emit(StudioEvent::PreviewLocalFile(
                            path.to_string_lossy().into_owned(),
                        ));
                    }
                }
            });
        let home_recovery_available =
            composer.read(cx).recoverable_home_draft_excerpt().is_some();
        let status = agent.turn_status();
        let (recent_workspaces, recent_workspace_store_failed) =
            match crate::workspaces::load_or_migrate(&store_root) {
                Ok(workspaces) => (workspaces, false),
                Err(_) => (Vec::new(), true),
            };
        let initial_notice =
            recent_workspace_store_failed.then_some("project.storage_error");
        // Read the journal up front: an accepted message outlives the process,
        // so it must be visible again before anything is submitted this run.
        let pending_receipts = agent.pending_acceptances();
        let visible_receipts = agent.visible_acceptances();
        let dismissed_receipt_ids = agent.dismissed_receipt_ids();
        let mut panel = Self {
            ui,
            theme,
            feed,
            composer,
            thumbnails,
            pending_receipts,
            visible_receipts,
            dismissed_receipt_ids,
            retrying_receipts: std::collections::HashSet::new(),
            overriding_reports: std::collections::HashSet::new(),
            pending_card_selected: std::collections::HashMap::new(),
            resolving_cards: std::collections::HashSet::new(),
            pending_card_focus: None,
            pending_cards_scroll: gpui::ScrollHandle::new(),
            pending_card_focus_handles: std::collections::HashMap::new(),
            pending_card_scroll_target: None,
            pending_card_focus_target: None,
            active_attentions: Vec::new(),
            all_attentions_map: agent.session_attention_map(),
            dismissing_attentions: std::collections::HashSet::new(),
            stale_attention_notice: None,
            expanded_reason_keys: std::collections::HashSet::new(),
            _composer_sub: composer_sub,
            _feed_sub: feed_sub,
            _open_attention_sub: open_attention_sub,
            _reveal_sub: reveal_sub,
            _deliverables_sub: deliverables_sub,
            _artifact_sub: artifact_sub,
            _inspect_sub: inspect_sub,
            _bubble_chip_sub: bubble_chip_sub,
            _preview_local_sub: preview_local_sub,
            _feed_notice_sub: feed_notice_sub,
            _working_sub: working_sub,
            submission: None,
            submission_pending: false,
            submission_generation: 0,
            submission_stop: None,
            retrying_delivery: None,
            working,
            status,
            last_elapsed: None,
            initialized: false,
            last_drain_check: None,
            _theme_sub: theme_sub,
            _overlay_sub: overlay_sub,
            prompt,
            recent_workspaces,
            draft_workspace: None,
            recent_workspace_store_failed,
            active_workspace_status: None,
            recent_workspace_unavailable: std::collections::HashSet::new(),
            agent,
            credits: crate::CreditsViewState::Unavailable,
            board_credits: crate::BoardCreditsSnapshot::default(),
            popover: if model_info_open {
                ActivePopover::ModelInfo
            } else {
                ActivePopover::None
            },
            credits_close: None,
            board_snapshot: crate::ports::WorkBoardSnapshot::default(),
            popover_works: crate::router_works::PopoverWorksSnapshot::default(),
            local_env: crate::ports::LocalEnvSnapshot::default(),
            workspace_width_px: 0.0,
            workspace_height_px: 0.0,
            cached_mention_deliverables: Vec::new(),
            cached_mention_threads: Vec::new(),
            board_state: crate::board::BoardState::default(),
            trace_filter: crate::board::TraceFilter::All,
            cached_trace: None,
            cached_diagnostics: None,
            cached_active_context_reports: None,
            diagnostics_sub_view: crate::ports::DiagnosticsSubView::Calls,
            diagnostics_session_id: None,
            diagnostics_context_agent: crate::board::state::ROUTER_AGENT_ID
                .to_owned(),
            diagnostics_expanded_turns: std::collections::HashSet::new(),
            diagnostics_closing_turn: None,
            diagnostics_closing_turn_task: None,
            diagnostics_expanded_spans: std::collections::HashSet::new(),
            diagnostics_closing_span: None,
            diagnostics_closing_span_task: None,
            diagnostics_expanded_ctx_cats: std::collections::HashSet::new(),
            diagnostics_focused_span_id: None,
            diagnostics_copied_key: None,
            diagnostics_copy_epoch: 0,
            diagnostics_copy_task: None,
            diagnostics_sync_stamp: None,
            drawer_deck: crate::drawer::DrawerTabDeck::new(),
            drawer_tab_scroll: gpui::ScrollHandle::new(),
            drawer_open: false,
            drawer_expanded: false,
            drawer_tab_epoch: 0,
            drawer_tab_dir: 1.0,
            drawer_width_spring_epoch: 0,
            drawer_files_expanded: false,
            drawer_works_expanded: false,
            drawer_search,
            _drawer_search_sub: drawer_search_sub,
            drawer_search_pending_clear: false,
            installed_skills: Vec::new(),
            home_sparkle_epoch: 0,
            home_greeting_epoch: 0,
            home_sparkle_clicks: 0,
            starter_confirm: None,
            home_recovery_available,
            pending_picked_files: Vec::new(),
            board_generation: 0,
            last_board_refresh: None,
            last_popover_works_refresh: None,
            last_chat_attention_refresh: None,
            last_trace_refresh: None,
            tiers: Vec::new(),
            i18n,
            model,
            catalog: ProviderCatalog::new(),
            cloud_ready: false,
            catalog_loading: false,
            plan,
            model_info_version,
            store_root,
            product,
            surface,
            automation_page: None,
            automation_editor: None,
            automation_confirm: None,
            conversation_automations: Vec::new(),
            notice: initial_notice,
            session_opened_by_user: false,
            deliverables: None,
            inspected_work: None,
            inspected_work_cache: std::collections::HashMap::new(),
            preview_state: PreviewState::default(),
            deliverables_view_scope:
                crate::drawer::DeliverablesFilterMode::Latest,
            drawer_width,
            drawer_resize: None,
            deliverable_statuses: std::collections::HashMap::new(),
            drawer_meta_generation: 0,
            drawer_meta_task: None,
            step_turn_toggled: std::collections::HashMap::new(),
            closing_step_turn: None,
            closing_step_turn_task: None,
            expanded_step_items: std::collections::HashSet::new(),
            closing_step_item: None,
            closing_step_item_task: None,
            drawer_step_copied: None,
            drawer_step_copy_epoch: 0,
            drawer_step_copy_task: None,
            shell_nav: flowy_ui::ShellNavState {
                dock_visible: true,
                can_back: false,
                can_forward: false,
                hosted_in_caption_bar: false,
            },
            host_owns_global_popovers: false,
            drafts: std::collections::HashMap::new(),
            active_quote: None,
            revision_target: None,
            quote_session: None,
            draft_quotes: std::collections::HashMap::new(),
            _quote_sub: quote_sub,
            prompt_pending: None,
            prompt_pending_content: None,
            _prompt_sub: prompt_sub,
            pump: None,
        };
        panel.start_pump(cx);
        panel.refresh_chat(cx);
        panel.refresh_mention_threads();
        panel.refresh_board_snapshot();
        panel.refresh_local_env();
        // A persisted failed status must be visible on the first frame too.
        panel.refresh_working(cx);
        panel
    }

    fn start_pump(&mut self, cx: &Context<'_, Self>) {
        self.pump = Some(cx.spawn(async move |weak, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let ok = weak.update(cx, |panel, cx| {
                    let updates = panel.agent.drain_updates();
                    if !updates.is_empty() {
                        panel.process_agent_updates(updates, cx);
                    }
                    let elapsed = panel.agent.working_elapsed_secs();
                    if panel.last_elapsed != elapsed {
                        panel.last_elapsed = elapsed;
                        panel.refresh_working(cx);
                    }
                    if !panel.agent.autonomous_drain() {
                        // Legacy caller-driven drain kept only for deterministic
                        // `StudioPanel::new` unit tests; production relies on
                        // kernel autonomous drain + `AgentUpdate::Receipt`.
                        let now = std::time::Instant::now();
                        let due = panel.last_drain_check.is_none_or(|last| {
                            now.duration_since(last) >= Duration::from_secs(5)
                        });
                        if due
                            && panel.initialized
                            && !panel.submission_pending
                            && !panel.status.is_busy()
                        {
                            panel.last_drain_check = Some(now);
                            panel.refresh_pending_receipts(cx);
                        }
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        }));
    }

    pub(crate) fn process_agent_updates(
        &mut self,
        updates: Vec<flowy_agent::AgentUpdate>,
        cx: &mut Context<'_, Self>,
    ) {
        if updates.is_empty() {
            return;
        }
        let initialized = updates.iter().any(|update| {
            matches!(update, flowy_agent::AgentUpdate::Initialized)
        });
        if initialized {
            self.initialized = true;
            // Startup always lands on Home: an existing history must not pull
            // the app back into the last thread. A session the user opened in
            // this run may restore into Chat, and an emptied conversation
            // steps back down to Home.
            if self.session_opened_by_user
                && matches!(
                    self.surface,
                    StudioSurface::Home | StudioSurface::Chat
                )
            {
                if self.agent.has_messages() {
                    self.surface = StudioSurface::Chat;
                } else {
                    self.surface = StudioSurface::Home;
                }
            } else if matches!(self.surface, StudioSurface::Chat)
                && !self.agent.has_messages()
            {
                self.surface = StudioSurface::Home;
            }
            if self.surface == StudioSurface::Home
                && let Some(pending_draft) = self.draft_workspace.clone()
            {
                if self.agent.active_session_id().is_some() {
                    let _ = self.agent.clear_active();
                    self.sync_quote_session();
                }
                self.apply_draft_workspace(Some(pending_draft));
            } else if self.agent.active_session_id().is_none() {
                self.apply_draft_workspace(None);
            }
            self.refresh_active_workspace_availability();
            if self.notice == Some("library.loading") {
                self.emit_notice(None, cx);
            }
        }
        if initialized {
            cx.emit(StudioEvent::Initialized);
        }
        // Background activity updates session contents, not the selected surface.
        if initialized
            || updates.iter().any(|update| {
                matches!(update, flowy_agent::AgentUpdate::Sessions)
            })
        {
            cx.emit(StudioEvent::SessionsChanged);
        }
        if updates
            .iter()
            .any(|update| matches!(update, flowy_agent::AgentUpdate::Artifacts))
        {
            cx.emit(StudioEvent::ArtifactsChanged);
        }
        let mut receipt_changed = false;
        let mut receipt_completed = false;
        let mut receipt_notice: Option<(&'static str, u8)> = None;
        let mut set_receipt_notice = |key: &'static str, priority: u8| {
            if receipt_notice.is_none_or(|(_, cur)| priority > cur) {
                receipt_notice = Some((key, priority));
            }
        };
        for update in &updates {
            if let flowy_agent::AgentUpdate::Receipt { state, .. } = update {
                receipt_changed = true;
                match state {
                    ReceiptState::Dead => {
                        set_receipt_notice("notice.receipt_gave_up", 3);
                    }
                    ReceiptState::Quarantined => {
                        set_receipt_notice("notice.receipt_quarantined", 2);
                    }
                    ReceiptState::Retrying if self.agent.autonomous_drain() => {
                        set_receipt_notice("notice.receipt_retrying", 1);
                    }
                    ReceiptState::Completed => {
                        receipt_completed = true;
                    }
                    _ => {}
                }
            }
        }
        if receipt_changed || (initialized && self.agent.autonomous_drain()) {
            self.sync_receipts();
        }
        if let Some((key, _)) = receipt_notice {
            self.emit_notice(Some(key), cx);
        }
        if receipt_completed {
            cx.emit(StudioEvent::TurnFinished);
        }
        let mut settled_sessions: Vec<String> = Vec::new();
        for update in &updates {
            if let flowy_agent::AgentUpdate::SessionResultSettled { session_id } =
                update
                && !settled_sessions.contains(session_id)
            {
                settled_sessions.push(session_id.clone());
            }
        }
        for session_id in settled_sessions {
            if let Some(settled) =
                self.agent.latest_settled_session_result(&session_id)
            {
                cx.emit(StudioEvent::SessionResultSettled(settled));
            }
        }
        if updates
            .iter()
            .any(|update| matches!(update, flowy_agent::AgentUpdate::Skills))
        {
            cx.emit(StudioEvent::SkillsChanged);
        }
        if updates.iter().any(|update| {
            matches!(update, flowy_agent::AgentUpdate::StorageError)
        }) {
            self.emit_notice(Some("notice.session_storage_failed"), cx);
        }
        let structural_update = initialized
            || receipt_changed
            || updates.iter().any(|update| {
                matches!(
                    update,
                    flowy_agent::AgentUpdate::Sessions
                        | flowy_agent::AgentUpdate::Artifacts
                        | flowy_agent::AgentUpdate::StorageError
                )
            });
        let prev_status = self.status.clone();
        self.refresh_chat_using_state(cx, structural_update, false);
        let status_changed = self.status != prev_status;
        if structural_update || status_changed {
            self.refresh_board_snapshot();
            self.refresh_mention_threads();
            self.last_trace_refresh = Some(std::time::Instant::now());
        } else {
            let active_sid = self.agent.active_session_id();
            let background_session_updated = updates.iter().any(|update| {
                matches!(
                    update,
                    flowy_agent::AgentUpdate::Session { id }
                        if active_sid.as_deref() != Some(id.as_str())
                )
            });
            if (background_session_updated || self.is_bg_tasks_open())
                && self.last_popover_works_refresh.is_none_or(|last| {
                    last.elapsed() >= Duration::from_millis(400)
                })
            {
                self.refresh_popover_works();
                cx.notify();
            }
            let board_throttle = if self.surface == StudioSurface::Board
                && self.board_state.selected_session_id().is_some_and(|sid| {
                    self.active_board_session_group()
                        .is_some_and(|group| group.is_running)
                        || self
                            .agent
                            .busy_session_ids()
                            .iter()
                            .any(|b| b == sid)
                }) {
                Duration::from_millis(400)
            } else {
                Duration::from_millis(1200)
            };
            if self.surface == StudioSurface::Board
                && self
                    .last_board_refresh
                    .is_none_or(|last| last.elapsed() >= board_throttle)
            {
                // While streaming deltas, refresh an active single-session
                // board every 400ms (and global board every 1.2s) to stay
                // responsive without per-token rebuilds; idle sessions do 0.
                self.refresh_board_snapshot();
                self.last_trace_refresh = Some(std::time::Instant::now());
            } else if let Some(trace_sid) = self.active_trace_session_id()
                && updates.iter().any(|update| {
                    matches!(
                        update,
                        flowy_agent::AgentUpdate::Session { id }
                            if id == &trace_sid
                    )
                })
                && self.last_trace_refresh.is_none_or(|last| {
                    last.elapsed() >= Duration::from_millis(300)
                })
            {
                self.refresh_trace_cache();
                self.last_trace_refresh = Some(std::time::Instant::now());
                cx.notify();
            }
        }
        if !self.agent.autonomous_drain() {
            let background_claim_settled = self.has_settled_claim();
            if initialized || background_claim_settled {
                // Startup is a level, not an edge: a receipt accepted by the
                // previous process must start without a second submit, and a
                // claim running in a background session must settle when it ends.
                self.refresh_pending_receipts(cx);
            }
        } else if initialized {
            cx.notify();
        }
    }

    fn has_settled_claim(&self) -> bool {
        self.agent.has_active_claim()
            && self
                .agent
                .claimed_session_status()
                .is_none_or(|status| !status.is_busy())
    }

    pub(crate) fn refresh_chat(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_chat_using_state(cx, true, true);
    }

    pub(super) fn refresh_chat_after_drain(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_chat_using_state(cx, true, false);
    }

    fn refresh_chat_using_state(
        &mut self,
        cx: &mut Context<'_, Self>,
        refresh_attention: bool,
        settle_stale_claim: bool,
    ) {
        self.sync_quote_session();
        let current_ws_key = self
            .agent
            .active_bound_workspace()
            .map(|root| crate::workspaces::lexical_path_key(&root));
        if current_ws_key.as_deref()
            != self
                .active_workspace_status
                .as_ref()
                .map(|(key, _)| key.as_str())
        {
            self.refresh_active_workspace_availability();
        }
        let session = self.agent.active_session_id();
        let history = self.agent.chat_history();
        let status = history.status.clone();
        let suppress_trailing_stopped = session
            .as_deref()
            .and_then(|sid| self.agent.session_stop_handoff(sid))
            .is_some_and(|manifest| {
                crate::pending_card::stop_handoff_has_details(&manifest)
            });
        let turn_attentions = if refresh_attention
            || status != self.status
            || self
                .last_chat_attention_refresh
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(400))
        {
            self.last_chat_attention_refresh = Some(std::time::Instant::now());
            self.active_attentions =
                session.as_deref().map_or_else(Vec::new, |sid| {
                    self.agent.session_attention_items(sid)
                });
            Some(session.as_deref().map_or_else(Vec::new, |sid| {
                self.agent
                    .session_turn_attentions(sid, &self.active_attentions)
            }))
        } else {
            None
        };
        self.feed.update(cx, |feed, cx| {
            feed.set_suppress_trailing_stopped(suppress_trailing_stopped);
            if let Some(turn_attentions) = turn_attentions {
                feed.set_turn_attentions(turn_attentions, cx);
            }
            feed.sync_history(session, history, cx);
        });
        self.sync_drawer_files(cx);
        if status != self.status {
            let was_busy = self.status.is_busy();
            self.status = status;
            self.refresh_working(cx);
            self.refresh_diagnostics_cache();
            cx.notify();
            if was_busy && !self.status.is_busy() {
                if self.agent.autonomous_drain() {
                    self.sync_receipts();
                } else {
                    // Legacy caller-driven drain path for deterministic unit tests.
                    self.refresh_pending_receipts(cx);
                }
                cx.emit(StudioEvent::TurnFinished);
            }
        } else if settle_stale_claim
            && !self.agent.autonomous_drain()
            && !self.status.is_busy()
            && self.agent.has_active_claim()
            && self
                .agent
                .claimed_session_status()
                .is_none_or(|claimed| !claimed.is_busy())
        {
            // When a fast local turn transitions Idle -> Running -> Completed
            // before the first post-drain refresh, the subsequent refresh_chat
            // sees an unchanged Completed status and must still settle the claim.
            self.refresh_pending_receipts(cx);
        }
        if !self.agent.autonomous_drain() && self.has_settled_claim() {
            // Re-check the settled level as well as the busy-to-idle edge above:
            // the edge can be observed before the receipt claim itself settles.
            self.refresh_pending_receipts(cx);
        }
    }

    pub fn skill_catalog(&self) -> Vec<flowy_agent::InstalledSkill> {
        self.agent.skill_catalog()
    }

    pub fn set_skill_catalog(
        &mut self,
        skills: Vec<flowy_agent::InstalledSkill>,
        cx: &mut Context<'_, Self>,
    ) {
        self.agent.replace_skill_catalog(skills);
        cx.emit(StudioEvent::SkillsChanged);
        cx.notify();
    }

    pub(crate) fn refresh_working(&self, cx: &mut Context<'_, Self>) {
        let active_session = self.agent.active_session_id();
        let retrying_current = self
            .retrying_delivery
            .as_deref()
            .is_some_and(|session| active_session.as_deref() == Some(session));
        let label = if self.submission_pending {
            self.t("chat.status_running")
        } else if retrying_current {
            self.t("chat.status_saving_files")
        } else {
            self.working_label(&self.status)
        };
        let error = !self.submission_pending
            && !retrying_current
            && matches!(
                self.status,
                flowy_agent::TurnStatus::Error { .. }
                    | flowy_agent::TurnStatus::DeliveryFailed
            );
        let visible = self.submission_pending
            || retrying_current
            || working_line_visible(&self.status);
        let retry = !self.submission_pending
            && self.retrying_delivery.is_none()
            && matches!(self.status, flowy_agent::TurnStatus::DeliveryFailed);
        let retry_label = self.t("chat.retry_delivery");
        let copy_error_label = self.t("chat.copy_error");
        let copied_label = self.t("chat.copied");
        let inspect_error_label = self.t("chat.inspect_error_detail");
        self.working.update(cx, |working, cx| {
            working.set_label(label, visible, error, cx);
            working.set_retry(retry, retry_label, cx);
            working.set_error_actions(
                copy_error_label,
                copied_label,
                inspect_error_label,
                cx,
            );
        });
    }

    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n.clone();
        self.prompt.update(cx, |state, _cx| {
            state.set_accessibility(prompt_accessibility(&self.i18n));
        });
        self.composer
            .update(cx, |composer, cx| composer.sync_i18n(i18n.clone(), cx));
        self.feed.update(cx, |feed, cx| feed.sync_i18n(i18n, cx));
        self.refresh_working(cx);
        self.refresh_mention_threads();
        self.refresh_board_snapshot();
        cx.notify();
    }

    pub fn sync_model(
        &mut self,
        model: Model,
        plan: Plan,
        model_info_version: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.model = model;
        self.plan = plan;
        self.model_info_version = model_info_version;
        cx.notify();
    }

    pub fn set_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let notice = notice.or_else(|| {
            self.recent_workspace_store_failed
                .then_some("project.storage_error")
        });
        if self.notice != notice {
            self.notice = notice;
            cx.notify();
        }
    }

    pub fn credits_label(&self) -> String {
        self.credits.label(&self.i18n)
    }

    /// Label for the selected tier. Model ids stay inside the routing layer;
    /// the menu and chip only ever show product tier names.
    pub(crate) fn model_label(&self) -> String {
        self.t(self.model.name_key())
    }

    /// Replaces the tier rows after a catalog or entitlement refresh.
    pub fn set_tiers(
        &mut self,
        tiers: Vec<TierView>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tiers != tiers {
            self.tiers = tiers;
            cx.notify();
        }
    }

    pub(crate) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub(crate) fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.i18n.tf(key, vars)
    }

    /// Open the validated local folder holding `path` (rejecting executables,
    /// URIs, UNC shares, device namespaces, and symlinks / NTFS reparse points).
    pub(crate) fn reveal_file(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(folder) = crate::ports::resolve_safe_parent_dir(path) else {
            self.emit_notice(Some("project.view_failed"), cx);
            return;
        };
        if open::that(&folder).is_err() {
            self.emit_notice(Some("project.view_failed"), cx);
        }
    }

    pub(crate) fn emit_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let notice = notice.or_else(|| {
            self.recent_workspace_store_failed
                .then_some("project.storage_error")
        });
        self.notice = notice;
        cx.emit(StudioEvent::Notice(notice));
        cx.notify();
    }

    pub(crate) fn emit_model(&self, cx: &mut Context<'_, Self>) {
        cx.emit(StudioEvent::ModelChanged {
            model: self.model,
            plan: self.plan,
            model_info_version: self.model_info_version.clone(),
        });
    }

    pub fn note(&mut self, key: &'static str, cx: &mut Context<'_, Self>) {
        self.emit_notice(Some(key), cx);
    }

    pub(crate) fn refresh_mention_deliverables(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        self.cached_mention_deliverables = self
            .feed
            .read(cx)
            .artifact_items()
            .into_iter()
            .take(40)
            .map(|item| crate::composer::DeliverableMentionSeed {
                artifact_id: item.id,
                display_name: item.title,
                subtitle: (!item.description.trim().is_empty())
                    .then_some(item.description),
            })
            .collect();
    }

    pub(crate) fn refresh_mention_threads(&mut self) {
        self.cached_mention_threads = self
            .agent
            .list_sessions()
            .into_iter()
            .filter(|s| !s.archived)
            .take(40)
            .map(|session| {
                let title = crate::ports::redact_trace_text(&session.title);
                let title = if title.trim().is_empty() {
                    self.t("dock.chief_assistant")
                } else {
                    title
                };
                crate::composer::ThreadMentionSeed {
                    session_id: session.id,
                    title,
                    subtitle: None,
                }
            })
            .collect();
    }

    fn handle_context_chip_action(
        &mut self,
        action: &crate::context_chips::ContextChipAction,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            crate::context_chips::ContextChipAction::RevealWorkspaceFile(
                path,
            ) => {
                self.reveal_file(&path.to_string_lossy(), cx);
            }
            crate::context_chips::ContextChipAction::PreviewArtifact(id) => {
                cx.emit(StudioEvent::PreviewArtifact(id.clone()));
            }
            crate::context_chips::ContextChipAction::OpenConversation(sid) => {
                self.open_session(sid, cx);
            }
            crate::context_chips::ContextChipAction::OpenExternalUrl(url) => {
                if let Some(safe_url) =
                    crate::context_chips::validated_external_http_url(url)
                {
                    let _ = open::that(&safe_url);
                }
            }
            crate::context_chips::ContextChipAction::InspectSkill(_)
            | crate::context_chips::ContextChipAction::InspectPastedSnippet(
                _,
            ) => {}
        }
    }
}

impl Render for StudioPanel {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.thumbnails.update(cx, |cache, cx| {
            cache.drain_evicted_images(window, cx);
        });
        let model_label = self.model_label();
        let can_submit = self.can_submit_prompt();
        let active_sid = self.agent.active_session_id();
        let surface_mode = if self.surface == StudioSurface::Chat {
            crate::composer::ComposerSurfaceMode::ActiveChat
        } else {
            crate::composer::ComposerSurfaceMode::HomeDraft
        };
        let show_workspace_picker = self.surface == StudioSurface::Home;
        let bound_draft = self.draft_workspace.as_deref();
        let mention_workspace_root = if self.surface == StudioSurface::Home {
            self.draft_workspace.clone()
        } else {
            self.agent
                .active_bound_workspace()
                .or_else(|| self.draft_workspace.clone())
        };
        let workspace_label = bound_draft.map_or_else(
            || self.t("composer.workspace_default"),
            crate::workspaces::folder_basename,
        );
        let workspace_full_path = bound_draft.map(|root| {
            gpui::SharedString::from(crate::ports::display_path(root))
        });
        let workspace_bound = bound_draft.is_some();
        let stop_targets = active_sid
            .as_deref()
            .map_or_default(|sid| self.agent.session_stop_targets(sid));
        let all_stopping = !self.submission_pending
            && !stop_targets.is_empty()
            && stop_targets.iter().all(|t| t.stopping);
        let legacy_standard_session =
            active_sid.as_deref().is_some_and(|sid| {
                self.agent.session_role(sid)
                    == flowy_agent::SessionRole::Standard
            });
        let draft_recovery = (self.surface == StudioSurface::Home
            && self.home_recovery_available
            && self.composer.read(cx).is_editor_empty(cx))
        .then(|| {
            self.composer.read(cx).recoverable_home_draft_excerpt().map(
                |excerpt| {
                    let preview_excerpt = if excerpt.is_empty() {
                        self.t("composer.home_recovery_prefix")
                    } else {
                        format!(
                            "{}: {excerpt}",
                            self.t("composer.home_recovery_prefix")
                        )
                    };
                    crate::composer::DraftRecoveryBannerSpec {
                        preview_excerpt,
                        restore_label: self.t("composer.restore_home_draft"),
                        dismiss_label: self.t("composer.dismiss_home_draft"),
                    }
                },
            )
        })
        .flatten();
        let composer_state = crate::composer::ComposerViewState {
            surface_mode,
            active_session_id: active_sid,
            model: self.model,
            model_menu_open: self.is_model_menu_open(),
            running: self.submission_pending
                || self.status.is_busy()
                || !stop_targets.is_empty(),
            stopping: matches!(self.status, flowy_agent::TurnStatus::Stopping)
                || all_stopping,
            legacy_standard_session,
            model_label: gpui::SharedString::from(model_label),
            cloud_ready: can_submit,
            show_workspace_picker,
            workspace_menu_open: self.is_workspace_menu_open(),
            workspace_label: gpui::SharedString::from(workspace_label),
            workspace_full_path,
            workspace_bound,
            mention_workspace_root,
            installed_skills: self.installed_skills.clone(),
            deliverables: self.cached_mention_deliverables.clone(),
            threads: self.cached_mention_threads.clone(),
            active_quote: self.active_quote.clone(),
            revision_target: self.revision_target.clone(),
            draft_recovery,
            add_menu_open: self.is_add_menu_open(),
        };
        // Synchronize composer surface/session draft key BEFORE applying any
        // queued programmatic prompt so session/surface switches never stamp
        // into the previous session's or Home's persisted draft slot.
        self.composer.update(cx, |composer, cx| {
            composer.sync_state(composer_state, cx);
        });
        self.apply_prompt_pending(window, cx);
        self.apply_drawer_search_pending(window, cx);
        self.apply_pending_picked_files(window, cx);
        self.apply_pending_card_scroll_and_focus(window, cx);
        self.studio_shell(window, cx)
    }
}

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
mod tests;
