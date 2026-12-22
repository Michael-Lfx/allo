mod board_bridge;
mod board_turn_usage;
mod coordination;
mod history_paging;
mod init;
mod nav;
mod popover_snapshot;
mod pump;
#[cfg(test)]
pub use pump::extract_sent_prompt_history;
mod render;
mod submit;

use crate::composer::ComposerView;
use crate::drawer::WorkbenchDrawer;
use crate::feed::{ChatFeed, VerifySummaryRefreshSlot, WorkingIndicator};
use flowy_agent::{AgentHandle, Model, Plan, ProviderCatalog, ReceiptState};
use flowy_board::BoardView;
use flowy_i18n::I18n;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{Entity, EventEmitter, Task};
use std::path::PathBuf;
use std::sync::{Arc, atomic::AtomicBool};

pub use crate::types::{
    ActivePopover, LocalFilePreviewRequest, StudioConfig, StudioEvent,
    StudioSurface, TierPick, TierView, TurnUsageSyncItem,
    TurnUsageSyncPriority, TurnUsageSyncRequest,
};
pub use flowy_composer::AddMenuPage;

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

pub struct StudioPanel {
    pub ui: UiContext,
    pub theme: ResolvedTheme,
    pub prompt: Entity<gpui_kit::base::input::TextareaState>,
    pub(crate) feed: Entity<ChatFeed>,
    pub(crate) composer: Entity<ComposerView>,
    pub(crate) board: Entity<BoardView>,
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
        Arc<Vec<(flowy_agent::AcceptedMessage, ReceiptState)>>,
    /// Dismissed alert receipt IDs cached from `AgentHandle::dismissed_receipt_ids()`.
    pub(crate) dismissed_receipt_ids: std::collections::HashSet<String>,
    /// Verification report IDs currently executing `CardAction::OverrideDeliver`
    /// on a background worker (prevents double-click re-entry).
    pub(crate) overriding_reports: std::collections::HashSet<String>,
    /// Multi-select object ids ticked per `(session_id, card_id)`.
    pub(crate) pending_card_selected:
        std::collections::HashMap<(String, String), Vec<String>>,
    /// Dedicated async runner entity executing background pending-card / work actions.
    pub(crate) work_actions:
        Entity<crate::work_action_runner::WorkActionRunner>,
    /// Standalone right-hand workbench drawer entity (Hub / Preview / Steps / Diagnostics / Inspector).
    pub(crate) drawer: Entity<WorkbenchDrawer>,
    /// Local dialogue memory matter selector & preview picker controller.
    pub(crate) dialogue_memory:
        Entity<crate::dialogue_memory::DialogueMemoryController>,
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
    /// Whether the pending decision-card stack above the composer is expanded
    /// (defaults to collapsed capsule until expanded or attention-targeted).
    pub(crate) pending_cards_expanded: bool,
    /// Main-stage Swarm Work reading view state (Router vs child Work / Receipt).
    pub(crate) work_stage: crate::work_stage::WorkStageState,
    /// Active (undismissed) unified attention items for the active conversation.
    pub(crate) active_attentions: Vec<flowy_agent::AttentionItem>,
    /// Snapshot of active unified attention items (`root_session_id` -> items).
    pub(crate) all_attentions_map:
        Arc<std::collections::HashMap<String, Vec<flowy_agent::AttentionItem>>>,
    pub(crate) board_work_progress:
        Arc<crate::board_projection::BoardWorkProgressIndex>,
    /// Cardless/stale target explanation banner when a clicked card/task is no longer actionable.
    pub(crate) stale_attention_notice: Option<crate::StaleAttentionNotice>,
    /// Event keys whose cardless `查看原因` details are expanded inline.
    pub(crate) expanded_reason_keys: std::collections::HashSet<String>,
    _subscriptions: Vec<gpui::Subscription>,
    submission: Option<u128>,
    pub(crate) submission_pending: bool,
    submission_generation: u64,
    progress_sequence: u64,
    pub(crate) submission_stop: Option<Arc<AtomicBool>>,
    pub(crate) working: Entity<WorkingIndicator>,
    pub(crate) status: flowy_agent::TurnStatus,
    last_elapsed: Option<u64>,
    /// Set once the agent reports its first `Initialized` update.
    initialized: bool,
    /// Throttles the level-triggered drain check in the pump.
    last_drain_check: Option<std::time::Instant>,
    pub recent_workspaces: Vec<crate::workspaces::RecentWorkspace>,
    pub draft_workspace: Option<PathBuf>,
    recent_workspace_store_failed: bool,
    pub(crate) workspace_availability:
        crate::workspace_availability::WorkspaceAvailabilityCache,
    pub agent: AgentHandle,
    pub credits: crate::CreditsViewState,
    pub board_credits: crate::BoardCreditsSnapshot,
    pub(crate) popover: ActivePopover,
    pub(crate) add_menu_page: AddMenuPage,
    pub(crate) credits_close: Option<Task<()>>,
    pub(crate) board_snapshot: crate::ports::WorkBoardSnapshot,
    /// Consistent lightweight read-only host snapshot captured alongside each
    /// board/popover refresh so Dock and Popover read the exact same instant
    /// without per-getter locks during `Render::render`.
    pub(crate) read_snapshot: crate::board_projection::StudioReadSnapshot,
    /// Monotonic revision bumped whenever `read_snapshot` is replaced so
    /// render-time drawer context/count projections skip unchanged copies.
    pub(crate) read_snapshot_rev: u64,
    /// Last `read_snapshot_rev` pushed to `WorkbenchDrawer::sync_read_context_quiet`.
    pub(crate) last_synced_drawer_snapshot_rev: std::cell::Cell<u64>,
    /// Revision-keyed cache for the floating A2 task drawer badge and projection (`R09`).
    pub(crate) task_drawer_cache: crate::router_works::TaskDrawerCache,
    /// Event-driven cached Router child-Works / background-tasks snapshot so
    /// `Render::render` never scans `AgentHandle` locks per frame.
    pub(crate) popover_works: crate::router_works::PopoverWorksSnapshot,
    pub(crate) local_env: crate::ports::LocalEnvSnapshot,
    pub(crate) workspace_width_px: f32,
    pub(crate) workspace_height_px: f32,
    pub(crate) trace_filter: crate::board::TraceFilter,
    /// Dirty-cached trace, diagnostics spans, and active context reports.
    pub(crate) diagnostics_cache:
        crate::diagnostics_cache::DiagnosticsTraceCache,
    pub(crate) installed_skills: Vec<crate::ports::SkillChip>,
    pub(crate) home_hero: crate::home::HomeHeroState,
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
    pub(crate) opus_mentions:
        std::sync::Arc<[crate::composer::OpusMentionSeed]>,
    /// Event-driven cached per-session sent user prompts (oldest -> newest)
    /// for empty-composer `Up`/`Down` recall (zero per-frame locks/clones).
    cached_sent_prompts: Arc<[String]>,
    cached_sent_prompts_key: Option<(Option<String>, usize, u64)>,
    /// Event-driven cached queued Router follow-ups for the active chat so
    /// `Render::render` never acquires `engine` locks per frame.
    cached_queued_followups: Arc<[crate::composer::QueuedFollowupBannerItem]>,
    pub(crate) board_generation: u64,
    pub(crate) snapshot_coordinator:
        crate::snapshot_coordinator::StudioSnapshotCoordinator,
    /// Background board snapshot single-flight guard (production only).
    pub(crate) board_snapshot_collect_inflight: bool,
    pub(crate) board_snapshot_collect_coalesced: u32,
    pub(crate) board_snapshot_inflight_fingerprint:
        Option<crate::snapshot_coordinator::SnapshotCollectFingerprint>,
    pub(crate) board_snapshot_active_reason:
        crate::snapshot_coordinator::SnapshotRefreshReason,
    pub(crate) board_snapshot_pending_sync_visible: bool,
    /// Active turn IDs seen in the previous board snapshot so newly settled
    /// turns trigger an immediate foreground sync even while viewing Chat/Home.
    pub(crate) prev_active_turn_ids: std::collections::BTreeSet<String>,
    pub(crate) last_board_refresh: Option<std::time::Instant>,
    pub(crate) last_popover_works_refresh: Option<std::time::Instant>,
    last_chat_attention_refresh: Option<std::time::Instant>,
    pub(crate) last_trace_refresh: Option<std::time::Instant>,
    pub(crate) verify_summary_refresh: crate::feed::VerifySummaryRefreshSlot,
    pub tiers: Vec<TierView>,
    pub i18n: I18n,
    pub model: Model,
    /// Herdsman model name shown on the composer chip. Empty for cloud tiers
    /// and the developer engine, which keep their localized tier names.
    pub local_model_name: String,
    pub catalog: ProviderCatalog,
    pub cloud_ready: bool,
    pub catalog_loading: bool,
    pub plan: Plan,
    pub model_info_version: String,
    pub store_root: PathBuf,
    pub product: &'static str,
    pub surface: StudioSurface,
    /// Scheduled tasks of the open conversation, pushed by the host.
    pub(crate) conversation_automations: Vec<crate::ConversationAutomation>,
    pub notice: Option<&'static str>,
    /// Set once the user opens a conversation in this run. Startup initialization
    /// must not pull the app back into the last thread, but a session restored
    /// because the user asked for it should land on Chat.
    pub(crate) session_opened_by_user: bool,
    /// Mirrors shell navigation state (dock visibility + back/forward).
    pub(crate) shell_nav: flowy_ui::ShellNavState,
    /// When true, the outer host renders `Credits` and `EnvStatus` popovers at
    /// the window root instead of inside `StudioPanel::workspace`.
    pub(crate) host_owns_global_popovers: bool,
    /// When true, the outer host owns the unified A2 top shell bar and floating
    /// task drawer, so Studio omits duplicate navigation, global status pills,
    /// deliverables toggle, and chat `bg-tasks-pill` triggers.
    pub(crate) host_owns_shell_top_bar: bool,
    /// Outer shell content dimensions (logical px) supplied by the host's
    /// `PrepaintBounds` so the A2 task drawer height tier `K` (`740`/`880`) and
    /// width clamping stay accurate even while Studio is unmounted on another tab.
    pub(crate) shell_content_size_px: (f32, f32),
    /// Event-driven cached `FoldState::can_fold` for the active session so the
    /// A2 top bar `Fold section` button performs zero disk I/O per render frame (`R09`).
    pub(crate) cached_can_fold: bool,
    /// Session id last synchronized into `ChatFeed::set_fold_state`.
    pub(crate) last_fold_sync_session: Option<String>,
    /// True while the last synchronized fold state had an unsettled pending intent.
    pub(crate) pending_fold_active: bool,
    /// Forces the next pump refresh to re-read fold state (e.g. after sign-out).
    pub(crate) fold_state_dirty: bool,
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
    /// Prompt text waiting for the next render, which is the first point after
    /// most callers where a `Window` is available to install it.
    prompt_pending: Option<String>,
    /// Rich prompt content (including inline tokens) waiting for the next render.
    prompt_pending_content: Option<flowy_ui::InputContent>,
    pump: Option<Task<()>>,
    /// Sliding-window pagination coordinator for the active chat feed.
    pub(crate) history_window: crate::feed::HistoryWindowController,
    /// Test-only interceptor for paginated history loads (H-04 async barriers).
    #[cfg(test)]
    pub(crate) history_page_observer:
        Option<history_paging::HistoryPageObserver>,
    /// Test-only interceptor for `dispatch_work_revision` so native GPUI tests
    /// can hold dispatches in flight and assert exact count, body, and `req_id`.
    #[cfg(test)]
    pub(crate) revision_dispatch_observer: Option<RevisionDispatchObserver>,
}

#[cfg(test)]
pub type RevisionDispatchObserver = std::sync::Arc<
    dyn Fn(
            &str,
            &str,
            &str,
            &str,
        )
            -> Task<Result<flowy_agent::DispatchWorkResult, &'static str>>
        + Send
        + Sync,
>;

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
    pub fn credits_label(&self) -> String {
        self.credits.format_label(|key| self.i18n.t(key))
    }

    pub fn set_host_owns_shell_top_bar(
        &mut self,
        owned: bool,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.host_owns_shell_top_bar != owned {
            self.host_owns_shell_top_bar = owned;
            cx.notify();
        }
    }

    #[must_use]
    pub const fn host_owns_shell_top_bar(&self) -> bool {
        self.host_owns_shell_top_bar
    }

    pub const fn set_shell_content_size_px(&mut self, width: f32, height: f32) {
        self.shell_content_size_px = (width, height);
    }

    #[must_use]
    pub fn is_drawer_overlay(&self) -> bool {
        let w = if self.shell_content_size_px.0 > 0.0 {
            self.shell_content_size_px.0
        } else {
            self.workspace_width_px
        };
        crate::drawer::should_drawer_overlay(w)
    }

    pub fn return_to_router_from_host(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.return_to_router_stage(cx);
    }

    #[must_use]
    pub fn is_drawer_open(&self, cx: &gpui::App) -> bool {
        self.drawer.read(cx).is_open()
    }

    #[must_use]
    pub fn host_deliverable_count(&self, cx: &gpui::App) -> usize {
        self.drawer.read(cx).deliverable_count(cx)
    }

    #[must_use]
    pub const fn host_env_needs_attention(&self) -> bool {
        !matches!(self.local_env.overall, crate::ports::EnvSeverity::Ready)
    }

    pub fn toggle_deliverables_from_host(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.toggle_deliverables(cx);
    }

    pub fn close_drawer_from_host(&mut self, cx: &mut gpui::Context<'_, Self>) {
        self.reset_drawer(cx);
        cx.notify();
    }

    pub fn toggle_env_status_popover(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.handle_global_status_action(
            crate::studio_top_bar::GlobalStatusAction::ToggleEnvStatus,
            cx,
        );
    }

    /// Label for the selected tier. Cloud rows use the product tier name.
    /// A Herdsman selection shows that model's own name.
    pub(crate) fn model_label(&self) -> String {
        if self.model == Model::Local && !self.local_model_name.is_empty() {
            Self::short_model_name(&self.local_model_name)
        } else {
            self.t(self.model.name_key())
        }
    }

    fn short_model_name(name: &str) -> String {
        const LIMIT: usize = 28;
        if name.chars().count() <= LIMIT {
            return name.to_owned();
        }
        let mut short: String = name.chars().take(LIMIT - 3).collect();
        short.push_str("...");
        short
    }

    pub(crate) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    #[cfg(test)]
    pub(crate) fn tf(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.i18n.tf(key, vars)
    }

    pub(crate) fn emit_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let notice = notice.or_else(|| {
            self.recent_workspace_store_failed
                .then_some("project.storage_error")
        });
        self.notice = notice;
        cx.emit(StudioEvent::Notice(notice));
        cx.notify();
    }

    pub(crate) fn emit_model(&self, cx: &mut gpui::Context<'_, Self>) {
        cx.emit(StudioEvent::ModelChanged {
            model: self.model,
            plan: self.plan,
            model_info_version: self.model_info_version.clone(),
        });
    }

    pub fn note(
        &mut self,
        key: &'static str,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.emit_notice(Some(key), cx);
    }

    /// The host pushes the open conversation's scheduled tasks here. The
    /// list popover closes itself once the conversation has none left.
    pub fn set_conversation_automations(
        &mut self,
        items: Vec<crate::ConversationAutomation>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if items == self.conversation_automations {
            return;
        }
        self.conversation_automations = items;
        if self.conversation_automations.is_empty()
            && self.popover == ActivePopover::Automations
        {
            self.close_all_popovers();
        }
        cx.notify();
    }

    /// Opens the conversation's `⏰ N` scheduled tasks popover when the panel is
    /// on the Chat surface and has matching tasks.
    pub fn open_automations_popover(
        &mut self,
        target: Option<flowy_automation::AutomationId>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Chat
            || self.conversation_automations.is_empty()
        {
            return;
        }
        if let Some(id) = target
            && !self
                .conversation_automations
                .iter()
                .any(|item| item.automation.id == id)
        {
            return;
        }
        self.open_popover(ActivePopover::Automations);
        cx.notify();
    }

    /// Where a queued receipt belongs, in the user's words.
    #[cfg(test)]
    pub(crate) fn receipt_owner(
        &self,
        receipt: &flowy_agent::AcceptedMessage,
    ) -> String {
        crate::popover_layout::resolve_receipt_owner(
            &self.agent,
            receipt,
            &self.i18n,
        )
    }

    /// Opens `path` in the OS default application after verifying the
    /// safe-extension allowlist before AND after resolving the canonical local
    /// file path (closes TOCTOU symlink-to-executable swap windows).
    pub(crate) fn open_file_externally(
        &mut self,
        path: &str,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if let Err(notice) = crate::open_safe_local_file(path) {
            self.emit_notice(Some(notice), cx);
        }
    }

    #[must_use]
    pub const fn cached_can_fold_current_section(&self) -> bool {
        !self.work_stage.is_active() && self.cached_can_fold
    }

    /// Leaves the current task so a new work can start from Home.
    ///
    /// An empty Home composer receives `starter`. A draft the user already
    /// typed is left in place.
    pub fn start_fresh_home_task(
        &mut self,
        starter: &str,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.host_owns_shell_top_bar {
            self.open_primary_router(cx);
            if self.prompt_text(cx).trim().is_empty() && !starter.is_empty() {
                self.fill_prompt(starter, cx);
            }
            return;
        }
        let idle_home = self.agent.active_session_id().is_none()
            && self.surface != StudioSurface::Chat;
        self.bind_default_workspace(cx);
        if idle_home && self.prompt_text(cx).trim().is_empty() {
            self.fill_prompt(starter, cx);
        }
    }

    /// Rebinds new sessions to the default isolated workspace without
    /// discarding the user's in-progress composer draft.
    pub(crate) fn bind_default_workspace(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.host_owns_shell_top_bar {
            if self.work_stage.is_active() {
                self.return_to_router_stage(cx);
            }
            self.revision_target = None;
            self.close_board_modal_state(cx);
            self.apply_draft_workspace(None);
            self.sync_dialogue_memory_context(false, cx);
            self.sync_dialogue_memory_popovers(cx);
            self.refresh_popover_works(cx);
            self.refresh_local_env();
            cx.notify();
            return;
        }
        if self.draft_workspace.is_none()
            && self.agent.active_session_id().is_none()
            && !self.work_stage.is_active()
        {
            self.apply_draft_workspace(None);
            self.refresh_local_env();
            cx.notify();
            return;
        }
        let _ = self.exit_work_stage_for_home(cx);
        let clear_error = if self.agent.active_session_id().is_some() {
            let err = self.agent.clear_active().err();
            self.composer.update(cx, |c, cx| {
                let _ = c.clear_memory_preview(cx);
            });
            err
        } else {
            None
        };
        self.invalidate_submission(cx);
        self.revision_target = None;
        self.close_board_modal_state(cx);
        self.reset_drawer(cx);
        self.apply_draft_workspace(None);
        if self.surface == StudioSurface::Chat {
            self.surface = StudioSurface::Home;
            self.refresh_chat(cx);
        }
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.refresh_popover_works(cx);
        self.refresh_local_env();
        self.emit_notice(clear_error, cx);
        cx.emit(StudioEvent::SessionsChanged);
        cx.notify();
    }

    /// Rebuilds the cached local environment health snapshot (never called per
    /// render frame).
    pub(crate) fn refresh_local_env(&mut self) {
        self.refresh_recent_workspace_availability();
        self.refresh_active_workspace_availability();
        let model_ready = self.agent.can_run_turns()
            && (self.cloud_ready || !self.agent.requires_cloud_ready());
        self.local_env = crate::ports::probe_local_env(
            &self.recent_workspaces,
            &self.installed_skills,
            model_ready,
            self.agent.semantic_verify_enabled(),
        );
    }

    /// Public entry point for `flowy-app` after mutating `cloud_ready`.
    pub fn refresh_env_status(&mut self, cx: &mut gpui::Context<'_, Self>) {
        self.refresh_local_env();
        cx.notify();
    }

    /// Pushes installed skills from `flowy-app` (`flowy-skills`) into Studio.
    pub fn set_installed_skills(
        &mut self,
        skills: Vec<crate::ports::SkillChip>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.installed_skills != skills {
            self.installed_skills = skills;
            self.refresh_local_env();
            cx.notify();
        }
    }

    /// Toggles the kernel L3 semantic verification disclosure switch.
    pub(crate) fn toggle_semantic_verify(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let next = !self.agent.semantic_verify_enabled();
        self.agent.set_semantic_verify_enabled(next);
        self.refresh_local_env();
        cx.notify();
    }

    pub(crate) fn refresh_active_workspace_availability(&mut self) {
        self.workspace_availability.refresh_active(&self.agent);
    }

    #[must_use]
    pub(crate) fn is_bound_workspace_available(
        &self,
        root: &std::path::Path,
    ) -> bool {
        self.workspace_availability.is_bound_available(root)
    }

    pub(crate) fn refresh_recent_workspace_availability(&mut self) {
        self.workspace_availability
            .refresh_recent(&self.recent_workspaces);
    }

    /// Overlay scope identifier of the currently open Studio popover, if any.
    #[must_use]
    pub const fn active_popup_scope(&self) -> Option<&'static str> {
        self.popover.scope()
    }

    /// Whether a host-mounted global status popover (`Credits` or `EnvStatus`)
    /// is currently open.
    #[must_use]
    pub const fn has_global_status_popover(&self) -> bool {
        matches!(
            self.popover,
            ActivePopover::Credits | ActivePopover::EnvStatus
        )
    }

    /// Dismisses whichever Studio popover, Board modal, or Board narrow drawer matches `scope`.
    /// Returns `true` when state changed and notified observers.
    pub fn dismiss_overlay(
        &mut self,
        scope: &str,
        cx: &mut gpui::Context<'_, Self>,
    ) -> bool {
        if scope == crate::dialogue_memory::MATTER_SWITCH_CONFIRM_SCOPE {
            return self.dialogue_memory.update(
                cx,
                crate::dialogue_memory::DialogueMemoryController::cancel_switch_confirm,
            );
        }
        if scope == crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE {
            return self.dialogue_memory.update(
                cx,
                crate::dialogue_memory::DialogueMemoryController::cancel_isolated_qa_confirm,
            );
        }
        if matches!(scope, "board-agent-trace" | "board-context-detail") {
            if self.active_board_modal_scope(cx) == Some(scope) {
                self.close_board_modal(cx);
                return true;
            }
            return false;
        }
        if scope == "board-inspector-drawer" {
            if !self.has_board_drawer() {
                return false;
            }
            self.close_board_drawer(cx);
            return true;
        }
        if (scope == "credit-card" && self.popover == ActivePopover::Credits)
            || self.popover.scope() == Some(scope)
        {
            self.close_all_popovers();
            self.sync_dialogue_memory_popovers(cx);
            cx.notify();
            return true;
        }
        false
    }

    /// Closes all mutually exclusive transient popovers in one place so new
    /// cockpit menus cannot be missed by navigation or dialog transitions.
    pub fn close_all_popovers(&mut self) {
        self.popover = ActivePopover::None;
        self.add_menu_page = AddMenuPage::Root;
        self.credits_close = None;
    }

    pub(crate) fn toggle_popover(&mut self, next: ActivePopover) {
        self.credits_close = None;
        self.add_menu_page = AddMenuPage::Root;
        self.popover = if self.popover == next {
            ActivePopover::None
        } else {
            next
        };
        if matches!(self.popover, ActivePopover::WorkspacePicker) {
            self.refresh_recent_workspace_availability();
        }
    }

    pub(crate) fn open_popover(&mut self, next: ActivePopover) {
        self.credits_close = None;
        self.add_menu_page = AddMenuPage::Root;
        self.popover = next;
        if matches!(self.popover, ActivePopover::WorkspacePicker) {
            self.refresh_recent_workspace_availability();
        }
    }

    #[must_use]
    pub(crate) const fn is_model_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::ModelMenu)
    }

    #[must_use]
    pub(crate) const fn is_bg_tasks_open(&self) -> bool {
        matches!(self.popover, ActivePopover::BgTasks)
    }

    #[must_use]
    pub(crate) const fn is_add_menu_open(&self) -> bool {
        matches!(
            self.popover,
            ActivePopover::AddMenu | ActivePopover::MemoryPicker
        )
    }

    #[must_use]
    pub(crate) const fn is_workspace_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::WorkspacePicker)
    }

    #[must_use]
    pub(crate) const fn is_permission_menu_open(&self) -> bool {
        matches!(self.popover, ActivePopover::PermissionMode)
    }

    pub(crate) fn request_permission_mode(
        &mut self,
        mode: flowy_agent::PermissionMode,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let Some(session_id) = self.agent.active_session_id() else {
            self.close_all_popovers();
            cx.notify();
            return;
        };
        if mode.is_full_access()
            && !self
                .agent
                .session_effective_permission_mode(&session_id)
                .is_full_access()
        {
            self.popover = ActivePopover::FullAccessConfirm;
            cx.notify();
            return;
        }
        self.apply_permission_mode(mode, cx);
    }

    pub(crate) fn confirm_full_access(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.apply_permission_mode(flowy_agent::PermissionMode::FullAccess, cx);
    }

    fn apply_permission_mode(
        &mut self,
        mode: flowy_agent::PermissionMode,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let Some(session_id) = self.agent.active_session_id() else {
            self.close_all_popovers();
            cx.notify();
            return;
        };
        if let Err(key) =
            self.agent.set_session_permission_mode(&session_id, mode)
        {
            self.emit_notice(Some(key), cx);
        }
        self.close_all_popovers();
        cx.notify();
    }

    /// Installs or clears the shared local `MemoryService` handle provided by
    /// the host application without creating a duplicate SQLite worker thread.
    pub fn set_memory_service(
        &mut self,
        service: Option<flowy_memory::MemoryService>,
        open_failed: bool,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.dialogue_memory.update(cx, |dm, cx| {
            dm.set_service(service, open_failed, cx);
        });
        cx.notify();
    }

    /// Returns `(root_session_id, matter_id)` for the active root conversation
    /// when returning from or entering the shared Memory Management page.
    #[must_use]
    pub fn active_root_session_matter_id(
        &self,
    ) -> (Option<String>, Option<String>) {
        let root_id = self
            .agent
            .active_session_id()
            .map(|id| self.agent.root_session_id(&id))
            .filter(|id| {
                self.agent.session_role(id) != flowy_agent::SessionRole::Worker
            });
        let matter_id = root_id
            .as_deref()
            .and_then(|id| self.agent.session_matter_id(id));
        (root_id, matter_id)
    }

    /// Queues keyboard focus on the composer prompt on the next render pass.
    pub fn focus_composer_on_next_render(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.pending_composer_focus = true;
        cx.notify();
    }

    /// Clears all in-memory dialogue memory preview selections while keeping
    /// the plain composer draft intact.
    pub fn clear_memory_preview(&mut self, cx: &mut gpui::Context<'_, Self>) {
        self.composer.update(cx, |c, cx| {
            let _ = c.clear_memory_preview(cx);
        });
        self.dialogue_memory.update(cx, |dm, cx| {
            dm.clear_pending_selections(cx);
            dm.set_preview_notice(None, cx);
        });
        cx.notify();
    }

    /// Synchronizes dialogue memory scope and unconditionally triggers revision
    /// revalidation for any currently selected preview entries (used when
    /// returning from 「管理记忆」 or `Section::Studio`).
    pub fn revalidate_dialogue_memory(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.sync_dialogue_memory_context(false, cx);
        crate::dialogue_memory::trigger_composer_revalidation(
            &self.composer,
            &self.dialogue_memory,
            cx,
        );
    }

    pub(crate) fn sync_dialogue_memory_context(
        &self,
        preserve_on_home_promotion: bool,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.work_stage.is_active() {
            return;
        }
        let active_sid = (self.surface != StudioSurface::Home)
            .then(|| self.agent.active_session_id())
            .flatten()
            .filter(|id| {
                self.agent.session_role(id) != flowy_agent::SessionRole::Worker
            });
        let (should_clear, should_revalidate) =
            self.dialogue_memory.update(cx, |dm, cx| {
                dm.sync_context(active_sid, preserve_on_home_promotion, cx)
            });
        if should_clear {
            self.composer.update(cx, |c, cx| {
                let _ = c.clear_memory_preview(cx);
            });
        } else if should_revalidate {
            crate::dialogue_memory::trigger_composer_revalidation(
                &self.composer,
                &self.dialogue_memory,
                cx,
            );
        }
    }

    pub(crate) fn sync_dialogue_memory_popovers(
        &self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let selector_open = self.popover == ActivePopover::MatterSelector;
        let picker_open = self.popover == ActivePopover::MemoryPicker;
        self.dialogue_memory.update(cx, |dm, cx| {
            dm.set_popover_visibility(selector_open, picker_open, cx);
        });
    }

    pub(crate) fn handle_dialogue_memory_event(
        &mut self,
        event: crate::dialogue_memory::DialogueMemoryEvent,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if self.work_stage.is_active()
            && matches!(
                event,
                crate::dialogue_memory::DialogueMemoryEvent::AddPreviewItem { .. }
                    | crate::dialogue_memory::DialogueMemoryEvent::ApplyRevalidation { .. }
            )
        {
            return;
        }
        use crate::dialogue_memory::DialogueMemoryHostAction as A;
        match crate::dialogue_memory::apply_dialogue_memory_event(
            event,
            &self.composer,
            &self.dialogue_memory,
            cx,
        ) {
            A::None => {}
            A::NewChat => {
                if self.host_owns_shell_top_bar {
                    self.open_primary_router(cx);
                    let _ = self.fold_current_section(cx);
                } else {
                    self.new_task(cx);
                }
            }
            A::OpenMemoryManagement => {
                self.close_all_popovers();
                self.sync_dialogue_memory_popovers(cx);
                cx.emit(StudioEvent::OpenMemoryManagement);
            }
            A::ClosePopovers => {
                self.close_all_popovers();
                self.sync_dialogue_memory_popovers(cx);
            }
            A::SessionsChanged => cx.emit(StudioEvent::SessionsChanged),
        }
        cx.notify();
    }

    pub(crate) fn build_drawer_host_snapshot(
        &self,
        cx: &gpui::App,
    ) -> crate::drawer::DrawerHostSnapshot {
        let runner = self.work_actions.read(cx);
        let board_failed_paths = if self.surface == StudioSurface::Board {
            crate::board_projection::collect_board_failed_paths(
                &self.board_snapshot,
                self.board_state(cx).selected_session_id(),
            )
        } else {
            std::collections::HashSet::new()
        };
        crate::drawer::DrawerHostSnapshot {
            surface: self.surface,
            status: self.status.clone(),
            trace_filter: self.trace_filter,
            popover: self.popover,
            workspace_width_px: self.workspace_width_px,
            visible_receipts: Arc::clone(&self.visible_receipts),
            all_attentions_map: Arc::clone(&self.all_attentions_map),
            board_work_progress: Arc::clone(&self.board_work_progress),
            retrying_receipts: runner.retrying_receipts().clone(),
            dismissing_attentions: runner.dismissing_attentions().clone(),
            cached_diagnostics: self
                .diagnostics_cache
                .cached_diagnostics
                .clone(),
            cached_active_context_reports: self
                .diagnostics_cache
                .cached_active_context_reports
                .clone(),
            board_failed_paths,
            full_access_roots: Arc::new(
                self.read_snapshot.full_access_root_ids(),
            ),
        }
    }

    pub(crate) fn sync_drawer_host_quiet(
        &self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        let snapshot = self.build_drawer_host_snapshot(cx);
        self.drawer.update(cx, |drawer, _| {
            drawer.sync_host_quiet(snapshot);
        });
        self.sync_drawer_read_context_quiet(cx);
    }

    pub(crate) fn clear_preview_state(&self, cx: &mut gpui::Context<'_, Self>) {
        self.drawer.update(cx, |drawer, _| {
            drawer.preview_state.clear();
        });
    }

    pub(crate) fn reset_drawer(&mut self, cx: &mut gpui::Context<'_, Self>) {
        let active_session = self.agent.active_session_id();
        self.sync_drawer_host_quiet(cx);
        if self.drawer.update(cx, |drawer, cx| {
            drawer.clear_undo_targets_if_session_changed(
                active_session.as_deref(),
                cx,
            );
            drawer.reset_local()
        }) {
            self.close_all_popovers();
        }
        self.refresh_trace_cache(cx);
    }

    #[cfg(test)]
    pub(crate) fn close_drawer(&mut self, cx: &mut gpui::Context<'_, Self>) {
        self.reset_drawer(cx);
        cx.notify();
    }

    pub(crate) fn deliverable_count(
        &self,
        cx: &gpui::Context<'_, Self>,
    ) -> usize {
        self.drawer.read(cx).deliverable_count(cx)
    }

    pub(crate) fn sync_drawer_files(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        if !self.drawer.read(cx).is_open() {
            return;
        }
        self.sync_drawer_host_quiet(cx);
        let outcome = self
            .drawer
            .update(cx, WorkbenchDrawer::sync_drawer_files_local);
        if outcome.needs_ctx {
            self.refresh_active_context_reports();
        }
        if outcome.refresh_trace {
            self.refresh_trace_cache(cx);
        } else if outcome.refresh_diag {
            self.refresh_diagnostics_cache(cx);
        } else if outcome.needs_ctx {
            self.sync_drawer_host_quiet(cx);
        }
        if outcome.evicted_failed {
            self.emit_notice(Some("verify.card.failed"), cx);
        }
    }

    pub(crate) fn open_deliverables(
        &mut self,
        files: Vec<flowy_agent::FileEntry>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.sync_drawer_host_quiet(cx);
        let (notice, opened) = self
            .drawer
            .update(cx, |d, cx| d.open_deliverables_local(files, cx));
        if opened {
            self.sync_drawer_for_active_work_stage(cx);
            self.close_all_popovers();
            self.refresh_trace_cache(cx);
            self.sync_drawer_undo_on_open(cx);
        }
        if let Some(notice) = notice {
            self.emit_notice(Some(notice), cx);
        }
    }

    pub(crate) fn toggle_deliverables(
        &mut self,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.sync_drawer_host_quiet(cx);
        let (opened, close_popovers) = self
            .drawer
            .update(cx, WorkbenchDrawer::toggle_deliverables_local);
        if opened || close_popovers {
            self.close_all_popovers();
        }
        self.refresh_trace_cache(cx);
        if opened {
            self.sync_drawer_for_active_work_stage(cx);
            self.sync_drawer_undo_on_open(cx);
        }
        cx.notify();
    }

    pub(crate) fn open_work_inspector(
        &mut self,
        work: crate::drawer::InspectedWork,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.sync_drawer_host_quiet(cx);
        self.drawer
            .update(cx, |d, cx| d.open_work_inspector_local(work, cx));
        self.close_all_popovers();
        self.refresh_trace_cache(cx);
        cx.notify();
    }

    fn handle_drawer_event(
        &mut self,
        event: crate::drawer::DrawerEvent,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        use crate::drawer::DrawerEvent as E;
        match event {
            E::Notice(key) => self.emit_notice(key, cx),
            E::CloseAllPopovers => {
                self.close_all_popovers();
                cx.notify();
            }
            E::TogglePopover(p) => {
                self.toggle_popover(p);
                cx.notify();
            }
            E::DrawerWidthChanged(w) => {
                cx.emit(StudioEvent::DrawerWidthChanged(w));
            }
            E::OpenBoardForCurrentSession => {
                self.open_board_for_current_session(cx);
            }
            E::OpenSession(sid) => self.open_session(&sid, cx),
            E::OpenAttentionTarget(t) => self.open_attention_target(t, cx),
            E::BeginWorkRevision {
                root_session_id,
                work_id,
                title,
            } => {
                self.begin_work_revision(&root_session_id, &work_id, title, cx);
            }
            E::DismissAttention {
                root_session_id,
                event_key,
            } => self.dismiss_attention(root_session_id, event_key, cx),
            E::StopSessionTurn { session_id } => {
                self.stop_session_turn(&session_id, cx);
            }
            E::RetryDeadReceipt { receipt_id } => {
                self.retry_dead_receipt(&receipt_id, cx);
            }
            E::RetryDelivery {
                session_id,
                submission_id,
            } => {
                self.retry_delivery_for_session(&session_id, submission_id, cx);
            }
            E::RouterWorkAction(action) => {
                self.handle_router_work_action(action, cx);
            }
            E::QuoteFileToComposer { path } => {
                self.quote_file_to_composer(&path, None, cx);
            }
            E::RequestFixInChat { summary, path } => {
                self.request_fix_in_chat(summary, path, None, cx);
            }
            E::PreviewArtifact(id) => {
                if !self.host_owns_shell_top_bar
                    || !self.try_open_drawer_artifact_preview(&id, cx)
                {
                    cx.emit(StudioEvent::PreviewArtifact(id));
                }
            }
            E::PreviewLocalFile(req) => {
                cx.emit(StudioEvent::PreviewLocalFile(req));
            }
            E::SaveArtifact(id) => cx.emit(StudioEvent::SaveArtifact(id)),
            E::RevealFile(path) => self.reveal_file(&path, cx),
            E::OpenFileExternally(path) => self.open_file_externally(&path, cx),
            E::SetTraceFilter(filter) => {
                self.trace_filter = filter;
                self.sync_board_view(cx);
                cx.notify();
            }
            E::Inspect(req) => self.handle_inspect(req, cx),
            E::RefreshDiagnosticsCache => self.refresh_diagnostics_cache(cx),
            E::RefreshTraceCache => self.refresh_trace_cache(cx),
            E::RefreshActiveContextReports => {
                self.refresh_active_context_reports();
                self.sync_drawer_host_quiet(cx);
                cx.notify();
            }
            E::DiagnosticsStateChanged => self.sync_board_view(cx),
            E::PopoutTraceModal(sid) => self.open_session_trace_modal(sid, cx),
            E::PopoutContextModal {
                session_id,
                agent_id,
                focus_category,
            } => self.open_session_context_modal(
                session_id,
                agent_id,
                focus_category,
                cx,
            ),
            E::UndoVerifiedMutation {
                task_id,
                target_wal_seq,
            } => VerifySummaryRefreshSlot::emit_undo_event(
                &self.agent,
                String::new(),
                task_id,
                target_wal_seq,
                cx,
            ),
        }
    }
}

impl history_paging::HistoryPagingHost for StudioPanel {
    fn agent(&self) -> &AgentHandle {
        &self.agent
    }

    fn feed(&self) -> &Entity<ChatFeed> {
        &self.feed
    }

    fn history_window(&self) -> &crate::feed::HistoryWindowController {
        &self.history_window
    }

    fn history_window_mut(
        &mut self,
    ) -> &mut crate::feed::HistoryWindowController {
        &mut self.history_window
    }

    fn refresh_sent_prompts(
        &mut self,
        session: Option<&str>,
        lines: &[flowy_agent::ChatLine],
    ) {
        self.refresh_sent_prompt_history_cache(session, lines);
    }

    fn emit_paging_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut gpui::Context<'_, Self>,
    ) {
        self.emit_notice(notice, cx);
    }

    #[cfg(test)]
    fn history_page_observer(
        &self,
    ) -> Option<history_paging::HistoryPageObserver> {
        self.history_page_observer.clone()
    }
}

#[cfg(test)]
mod tests;
