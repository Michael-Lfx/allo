//! Standalone right-hand workbench drawer GPUI entity (`WorkbenchDrawer`).
//!
//! Owns the drawer tab deck, open/expanded/resize lifecycle, Hub search input,
//! deliverables metadata probe, async file preview state, execution steps state,
//! and diagnostics tab state. Emits [`DrawerEvent`] for host-level actions
//! without referencing `StudioPanel`.

mod diagnostics;
mod preview;
mod steps;
mod team_live;
mod workspace_sync;

pub use diagnostics::DiagnosticsDrawerState;
pub use steps::ExecutionStepsDrawerState;

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use flowy_agent::{AcceptedMessage, AgentHandle, AttentionItem, ReceiptState};
use flowy_i18n::I18n;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    App, AppContext, Context, Entity, EventEmitter, IntoElement, Render,
    ScrollHandle, Subscription, Task, Window,
};
use gpui_kit::base::input::{InputEvent, InputState};

use crate::board::context_report::{AgentContextReport, ContextCategoryKind};
use crate::drawer::{
    DRAWER_DEFAULT_W, DRAWER_MAX_W, DRAWER_MIN_W, DeliverablesFilterMode,
    DeliverablesSource, DrawerHubLabels, DrawerScope, DrawerTabDeck,
    DrawerTabId, FileIndexStatus, InspectedWork, PreviewKeepTarget,
    PreviewState, clamp_drawer_preferred, compute_drawer_width_expanded,
};
use crate::feed::ChatFeed;
use crate::panel::{ActivePopover, StudioSurface};
use crate::ports::{InvocationSpan, TraceFilter};

/// Host-level side effects emitted upward from [`WorkbenchDrawer`] to its owner.
#[derive(Clone, Debug)]
pub enum DrawerEvent {
    Notice(Option<&'static str>),
    CloseAllPopovers,
    TogglePopover(ActivePopover),
    DrawerWidthChanged(f32),
    OpenAttentionTarget(crate::AttentionNavTarget),
    DismissAttention {
        root_session_id: String,
        event_key: String,
    },
    StopSessionTurn {
        session_id: String,
    },
    RetryDeadReceipt {
        receipt_id: String,
    },
    RetryDelivery {
        session_id: String,
        submission_id: Option<String>,
    },
    RouterWorkAction(crate::router_works::RouterWorkAction),
    QuoteFileToComposer {
        path: String,
    },
    PreviewArtifact(String),
    PreviewTaskArtifact(String),
    PreviewLocalFile(crate::LocalFilePreviewRequest),
    SaveArtifact(String),
    RevealFile(String),
    OpenFileExternally(String),
    SetTraceFilter(TraceFilter),
    Inspect(crate::ports::InspectRequest),
    RefreshDiagnosticsCache,
    RefreshTraceCache,
    RefreshActiveContextReports,
    DiagnosticsStateChanged,
    PopoutTraceModal(String),
    PopoutContextModal {
        session_id: String,
        agent_id: String,
        focus_category: ContextCategoryKind,
    },
    /// Host-only rollback request emitted when the user clicks "Undo changes"
    /// on a drawer deliverable, published artifact, or workspace WAL row.
    UndoVerifiedMutation {
        task_id: String,
        target_wal_seq: u64,
    },
}

/// Host-owned snapshots pushed into [`WorkbenchDrawer`] prior to rendering or
/// inspecting so drawer views never reference `StudioPanel`.
#[derive(Clone, Debug)]
pub struct DrawerHostSnapshot {
    pub surface: StudioSurface,
    pub status: flowy_agent::TurnStatus,
    pub trace_filter: TraceFilter,
    pub popover: ActivePopover,
    pub workspace_width_px: f32,
    pub visible_receipts: Arc<Vec<(AcceptedMessage, ReceiptState)>>,
    pub all_attentions_map: Arc<HashMap<String, Vec<AttentionItem>>>,
    pub board_work_progress:
        Arc<crate::board_projection::BoardWorkProgressIndex>,
    pub retrying_receipts: HashSet<String>,
    pub dismissing_attentions: HashSet<String>,
    pub cached_diagnostics: Option<(String, Arc<Vec<InvocationSpan>>)>,
    pub cached_active_context_reports:
        Option<(String, Arc<Vec<AgentContextReport>>)>,
    pub board_failed_paths: HashSet<String>,
    /// Root sessions whose effective mode is full access.
    pub full_access_roots: Arc<HashSet<String>>,
}

impl Default for DrawerHostSnapshot {
    fn default() -> Self {
        Self {
            surface: StudioSurface::Home,
            status: flowy_agent::TurnStatus::Idle,
            trace_filter: TraceFilter::All,
            popover: ActivePopover::None,
            workspace_width_px: 0.0,
            visible_receipts: Arc::default(),
            all_attentions_map: Arc::default(),
            board_work_progress: Arc::default(),
            retrying_receipts: HashSet::new(),
            dismissing_attentions: HashSet::new(),
            cached_diagnostics: None,
            cached_active_context_reports: None,
            board_failed_paths: HashSet::new(),
            full_access_roots: Arc::default(),
        }
    }
}

#[derive(Clone, Debug)]
pub(in crate::drawer) struct SyncedReadContext {
    pub(in crate::drawer) active_session_id: Option<String>,
    pub(in crate::drawer) workspace_root: Option<String>,
    pub(in crate::drawer) child_works: Arc<[flowy_agent::ChildWorkSummary]>,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DeliverableCountCache {
    scope_rev: u64,
    read_context_rev: u64,
    deliverables_rev: u64,
    feed_latest_count: usize,
    feed_session_artifacts_len: usize,
    count: usize,
}

/// Standalone GPUI entity owning the right-hand workbench drawer.
pub struct WorkbenchDrawer {
    pub ui: UiContext,
    pub theme: ResolvedTheme,
    pub i18n: I18n,
    pub agent: AgentHandle,
    pub feed: Entity<ChatFeed>,
    pub host: DrawerHostSnapshot,
    pub drawer_deck: DrawerTabDeck,
    pub(in crate::drawer) recent_files:
        Vec<(String, crate::drawer::PreviewSourceMeta)>,
    preview_sources:
        std::collections::HashMap<String, crate::drawer::PreviewSourceMeta>,
    pub(crate) inspector_scroll: ScrollHandle,
    pub drawer_tab_scroll: ScrollHandle,
    pub drawer_open: bool,
    pub drawer_expanded: bool,
    /// Monotonic transition epoch incremented ONLY on genuine drawer tab changes
    /// so background syncs never replay tab slide animations.
    pub drawer_tab_epoch: u64,
    /// Horizontal slide direction (`+1.0` rightward / new tab, `-1.0` leftward / close).
    pub drawer_tab_dir: f32,
    /// Monotonic spring key bumped when manual resize ends so width does not
    /// spring back to a pre-drag value after releasing the handle.
    pub drawer_width_spring_epoch: u64,
    pub drawer_files_expanded: bool,
    pub drawer_search: Entity<InputState>,
    _drawer_search_sub: Subscription,
    drawer_search_pending_clear: bool,
    pub deliverables: Option<DeliverablesSource>,
    pub(crate) inspector_anchor:
        Option<(String, flowy_agent::ChatHistoryAnchor)>,
    pub inspected_work: Option<InspectedWork>,
    pub inspected_work_cache: HashMap<String, InspectedWork>,
    pub preview_state: PreviewState,
    pub deliverables_view_scope: DeliverablesFilterMode,
    pub drawer_width: f32,
    pub drawer_resize: Option<flowy_ui::PanelResizeDrag>,
    pub deliverable_statuses: HashMap<String, FileIndexStatus>,
    /// Live host-verified artifact path whose latest `VerifyReportRecord` is
    /// currently `Stale` (populated off-UI-thread in `refresh_drawer_metadata`),
    /// preventing historical chat `Verification` lines from keeping a misleading
    /// green pass pill after undo or post-verify edits.
    pub stale_verify_artifact_path: Option<String>,
    /// Active WAL rollback anchors (`mutation_wal` `Committed`) for the session
    /// identified by `undo_targets_session_id`.
    pub session_undo_targets: Vec<flowy_studio_ports::UndoTargetSummary>,
    pub undo_targets_session_id: Option<String>,
    pub undo_targets_loaded: bool,
    pub undo_in_flight: bool,
    drawer_meta_generation: u64,
    drawer_meta_task: Option<Task<()>>,
    pub steps_drawer: ExecutionStepsDrawerState,
    pub diagnostics_drawer: DiagnosticsDrawerState,
    pub active_scope: DrawerScope,
    pub(super) pending_keep_preview: Option<PreviewKeepTarget>,
    pub(in crate::drawer) team: team_live::LiveTeam,
    pub(in crate::drawer) synced_read_context: Option<SyncedReadContext>,
    pub(super) scope_rev: u64,
    read_context_rev: u64,
    pub(super) deliverables_rev: u64,
    pub(super) cached_deliverable_count: Cell<Option<DeliverableCountCache>>,
    #[cfg(test)]
    pub(super) deliverable_count_recomputes: Cell<usize>,
    pub on_open_library: Option<crate::UiWindowCallback>,
    pub hub_labels: DrawerHubLabels,
    /// Monotonic fence bumped on [`Self::reset`] so detached async completions
    /// cannot mutate state after close, session switch, or sign-out.
    generation: u64,
    _feed_sub: Subscription,
    _theme_sub: Subscription,
}

impl std::fmt::Debug for WorkbenchDrawer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkbenchDrawer")
            .field("drawer_open", &self.drawer_open)
            .field("drawer_expanded", &self.drawer_expanded)
            .field("active_tab", self.drawer_deck.active())
            .field("drawer_width", &self.drawer_width)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DrawerEvent> for WorkbenchDrawer {}

impl Render for WorkbenchDrawer {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.apply_drawer_search_pending(window, cx);
        self.render_drawer(window, cx)
    }
}

impl WorkbenchDrawer {
    pub fn new(
        agent: AgentHandle,
        feed: Entity<ChatFeed>,
        ui: UiContext,
        i18n: I18n,
        drawer_width: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let theme = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |drawer, entity, cx| {
            drawer.theme = entity.read(cx).resolved();
            cx.notify();
        });
        let drawer_search = cx.new(|cx| InputState::new(window, cx));
        let drawer_search_sub = cx.subscribe(
            &drawer_search,
            |drawer, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    drawer.drawer_search_pending_clear = false;
                    cx.notify();
                }
            },
        );
        let feed_sub = cx.observe(&feed, |drawer, _, _| {
            drawer.invalidate_deliverable_count_cache();
        });
        let hub_labels = DrawerHubLabels::from_i18n(&i18n);
        Self {
            ui,
            theme,
            i18n,
            agent,
            feed,
            host: DrawerHostSnapshot::default(),
            drawer_deck: DrawerTabDeck::new(),
            recent_files: Vec::new(),
            preview_sources: std::collections::HashMap::new(),
            inspector_scroll: ScrollHandle::new(),
            drawer_tab_scroll: ScrollHandle::new(),
            drawer_open: false,
            drawer_expanded: false,
            drawer_tab_epoch: 0,
            drawer_tab_dir: 1.0,
            drawer_width_spring_epoch: 0,
            drawer_files_expanded: false,
            drawer_search,
            _drawer_search_sub: drawer_search_sub,
            drawer_search_pending_clear: false,
            deliverables: None,
            inspector_anchor: None,
            inspected_work: None,
            inspected_work_cache: HashMap::new(),
            preview_state: PreviewState::default(),
            deliverables_view_scope: DeliverablesFilterMode::Latest,
            drawer_width,
            drawer_resize: None,
            deliverable_statuses: HashMap::new(),
            stale_verify_artifact_path: None,
            session_undo_targets: Vec::new(),
            undo_targets_session_id: None,
            undo_targets_loaded: false,
            undo_in_flight: false,
            drawer_meta_generation: 0,
            drawer_meta_task: None,
            steps_drawer: ExecutionStepsDrawerState::default(),
            diagnostics_drawer: DiagnosticsDrawerState::default(),
            active_scope: DrawerScope::Router,
            pending_keep_preview: None,
            team: team_live::LiveTeam::default(),
            synced_read_context: None,
            scope_rev: 0,
            read_context_rev: 0,
            deliverables_rev: 0,
            cached_deliverable_count: Cell::new(None),
            #[cfg(test)]
            deliverable_count_recomputes: Cell::new(0),
            on_open_library: None,
            hub_labels,
            generation: 0,
            _feed_sub: feed_sub,
            _theme_sub: theme_sub,
        }
    }

    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.hub_labels = DrawerHubLabels::from_i18n(&i18n);
        self.i18n = i18n;
        if self.drawer_deck.active().is_team() {
            self.refresh_team(cx);
        }
        cx.notify();
    }

    /// Updates host-owned snapshots silently right before rendering or state
    /// queries without scheduling a redundant notify cycle.
    pub fn sync_host_quiet(&mut self, host: DrawerHostSnapshot) {
        self.host = host;
    }

    pub const fn bump_width_spring_epoch(&mut self) {
        self.drawer_width_spring_epoch =
            self.drawer_width_spring_epoch.wrapping_add(1);
    }

    pub fn drain_evicted_images(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.preview_state.drain_evicted_images(window, cx);
    }

    #[must_use]
    pub const fn is_open(&self) -> bool {
        self.drawer_open
    }

    #[must_use]
    pub const fn is_resizing(&self) -> bool {
        self.drawer_resize.is_some()
    }

    /// Resets drawer state synchronously without emitting host events (used
    /// when `StudioPanel` drives the reset and updates caches/popovers itself).
    pub fn reset_local(&mut self) -> bool {
        self.generation = self.generation.wrapping_add(1);
        self.team.close();
        self.drawer_open = false;
        self.drawer_expanded = false;
        self.drawer_resize = None;
        self.drawer_width_spring_epoch =
            self.drawer_width_spring_epoch.wrapping_add(1);
        self.drawer_tab_epoch = 0;
        self.drawer_tab_dir = 1.0;
        self.drawer_files_expanded = false;
        self.pending_keep_preview = None;
        self.active_scope = DrawerScope::Router;
        self.bump_scope_rev();
        self.invalidate_deliverable_count_cache();
        self.steps_drawer.reset_transient();
        self.steps_drawer.clear_copy();
        self.diagnostics_drawer.reset();
        self.drawer_search_pending_clear = true;
        self.drawer_deck.on_session_changed();
        self.recent_files.clear();
        self.preview_sources.clear();
        self.deliverables = None;
        self.inspected_work = None;
        self.inspector_anchor = None;
        self.inspected_work_cache.clear();
        self.preview_state.clear();
        let close_drawer_popover =
            matches!(self.host.popover, ActivePopover::DrawerDiagCopy);
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        self.drawer_meta_task = None;
        self.deliverable_statuses.clear();
        self.stale_verify_artifact_path = None;
        close_drawer_popover
    }

    fn record_drawer_tab_transition(
        &mut self,
        was_open: bool,
        prev_ix: usize,
        prev_tab: &DrawerTabId,
    ) {
        if !was_open || !self.drawer_open {
            return;
        }
        if self.drawer_deck.active() != prev_tab {
            let next_ix = self.drawer_deck.active_index();
            self.drawer_tab_dir = if next_ix < prev_ix { -1.0 } else { 1.0 };
            self.drawer_tab_epoch =
                self.drawer_tab_epoch.wrapping_add(1).max(1);
        }
    }

    pub fn open_drawer_tab_local(
        &mut self,
        tab: DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        self.drawer_open = true;
        self.drawer_deck.open_or_focus(tab);
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        self.sync_active_drawer_tab_local(true, cx)
    }

    pub fn open_drawer_tab(
        &mut self,
        tab: DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        if self.open_drawer_tab_local(tab, cx) {
            cx.emit(DrawerEvent::RefreshActiveContextReports);
        }
        cx.emit(DrawerEvent::RefreshTraceCache);
    }

    fn select_drawer_tab_local(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) -> (bool, bool) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        if self.drawer_deck.set_active(tab) {
            self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
            let needs_ctx = self.sync_active_drawer_tab_local(true, cx);
            (true, needs_ctx)
        } else {
            (false, false)
        }
    }

    pub fn select_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        let (changed, needs_ctx) = self.select_drawer_tab_local(tab, cx);
        if changed {
            if needs_ctx {
                cx.emit(DrawerEvent::RefreshActiveContextReports);
            }
            cx.emit(DrawerEvent::RefreshTraceCache);
        }
    }

    fn close_drawer_tab_local(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) -> (bool, bool, bool) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        if !self.drawer_deck.close(tab) {
            return (false, false, false);
        }
        let mut close_diag_popover = false;
        match tab {
            DrawerTabId::FilePreview(path) => {
                self.pending_keep_preview = None;
                let path_str = path.to_string_lossy();
                self.preview_sources.remove(path_str.as_ref());
                if self.preview_state.file.as_deref() == Some(path_str.as_ref())
                {
                    self.preview_state.clear();
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                if self
                    .inspector_anchor
                    .as_ref()
                    .is_some_and(|(id, _)| id == work_id)
                {
                    self.inspector_anchor = None;
                }
                self.inspected_work_cache.remove(work_id);
                if self
                    .inspected_work
                    .as_ref()
                    .is_some_and(|work| work.tab_id() == *work_id)
                {
                    self.inspected_work = None;
                }
            }
            DrawerTabId::Diagnostics => {
                self.diagnostics_drawer.on_tab_closed();
                close_diag_popover =
                    self.host.popover == ActivePopover::DrawerDiagCopy;
            }
            DrawerTabId::Team | DrawerTabId::TeamTask(_) => {
                self.team.remove(tab);
            }
            DrawerTabId::Blank
            | DrawerTabId::Deliverables
            | DrawerTabId::Steps => {}
        }
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        let needs_ctx = self.sync_active_drawer_tab_local(true, cx);
        (true, close_diag_popover, needs_ctx)
    }

    pub fn close_drawer_tab(
        &mut self,
        tab: &DrawerTabId,
        cx: &mut Context<'_, Self>,
    ) {
        let (closed, close_diag_popover, needs_ctx) =
            self.close_drawer_tab_local(tab, cx);
        if closed {
            if close_diag_popover {
                cx.emit(DrawerEvent::CloseAllPopovers);
            }
            if needs_ctx {
                cx.emit(DrawerEvent::RefreshActiveContextReports);
            }
            cx.emit(DrawerEvent::RefreshTraceCache);
            cx.emit(DrawerEvent::DiagnosticsStateChanged);
        }
    }

    /// Removes any open `WorkInspector` tabs referencing sessions that no
    /// longer exist, resetting the drawer if the active inspector vanished.
    /// Returns `(changed, close_popovers, needs_context_reports)`.
    pub fn evict_missing_session_inspectors_local(
        &mut self,
        still_exists: impl Fn(&str) -> bool,
        cx: &mut Context<'_, Self>,
    ) -> (bool, bool, bool) {
        let dead_ids: Vec<String> = self
            .inspected_work_cache
            .iter()
            .filter_map(|(key, work)| match work {
                InspectedWork::Session { id, .. } if !still_exists(id) => {
                    Some(key.clone())
                }
                _ => None,
            })
            .collect();
        let active_dead = matches!(
            &self.inspected_work,
            Some(InspectedWork::Session { id, .. }) if !still_exists(id)
        );
        let mut changed = false;
        let mut close_popovers = false;
        let mut needs_ctx = false;
        for dead_id in dead_ids {
            let (closed, close_diag, tab_needs_ctx) = self
                .close_drawer_tab_local(
                    &DrawerTabId::WorkInspector(dead_id),
                    cx,
                );
            if closed {
                changed = true;
                close_popovers |= close_diag;
                needs_ctx |= tab_needs_ctx;
            }
        }
        if active_dead {
            close_popovers |= self.reset_local();
            needs_ctx = false;
            changed = true;
        }
        (changed, close_popovers, needs_ctx)
    }

    fn sync_active_drawer_tab(&mut self, cx: &mut Context<'_, Self>) {
        if self.sync_active_drawer_tab_local(true, cx) {
            cx.emit(DrawerEvent::RefreshActiveContextReports);
        }
        cx.emit(DrawerEvent::RefreshTraceCache);
    }

    fn sync_active_drawer_tab_local(
        &mut self,
        backfill_deliverables: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        while let DrawerTabId::FilePreview(path) =
            self.drawer_deck.active().clone()
        {
            let path_str = path.to_string_lossy();
            if self.is_preview_path_failed(&path_str, cx) {
                self.drawer_deck.close(&DrawerTabId::FilePreview(path));
            } else {
                break;
            }
        }
        let mut needs_context_reports = false;
        let active = self.drawer_deck.active().clone();
        match active {
            DrawerTabId::Team | DrawerTabId::TeamTask(_) => {
                self.inspected_work = None;
                self.refresh_team(cx);
            }
            DrawerTabId::Blank | DrawerTabId::Deliverables => {
                self.inspected_work = None;
                if backfill_deliverables && self.deliverables.is_none() {
                    self.deliverables = self
                        .feed
                        .read(cx)
                        .latest_deliverables()
                        .map(DeliverablesSource::Latest);
                }
                self.refresh_drawer_metadata(cx);
            }
            DrawerTabId::Steps => {
                self.inspected_work = None;
            }
            DrawerTabId::Diagnostics => {
                self.inspected_work = None;
                if self.diagnostics_drawer.sub_view
                    == crate::ports::DiagnosticsSubView::Context
                    && self.host.cached_active_context_reports.is_none()
                {
                    needs_context_reports = true;
                }
            }
            DrawerTabId::FilePreview(path) => {
                self.inspected_work = None;
                let path_str = path.to_string_lossy().into_owned();
                if self.preview_state.file.as_deref() == Some(path_str.as_str())
                {
                    self.check_active_preview_freshness(cx);
                } else {
                    self.start_preview_load(path_str, cx);
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                self.inspected_work =
                    self.inspected_work_cache.get(&work_id).cloned();
            }
        }
        cx.notify();
        needs_context_reports
    }

    pub fn toggle_drawer_expanded(&mut self, cx: &mut Context<'_, Self>) {
        self.drawer_resize = None;
        self.drawer_expanded = !self.drawer_expanded;
        cx.notify();
    }

    pub fn drawer_search_query(&self, cx: &App) -> String {
        if self.drawer_search_pending_clear {
            return String::new();
        }
        self.drawer_search.read(cx).value().to_string()
    }

    pub fn clear_drawer_search(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer_search_pending_clear = false;
        if !self.drawer_search.read(cx).value().is_empty() {
            self.drawer_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
        cx.notify();
    }

    pub fn apply_drawer_search_pending(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if !self.drawer_search_pending_clear {
            return;
        }
        self.drawer_search_pending_clear = false;
        if !self.drawer_search.read(cx).value().is_empty() {
            self.drawer_search.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
    }

    pub fn toggle_drawer_files_expanded(&mut self, cx: &mut Context<'_, Self>) {
        self.drawer_files_expanded = !self.drawer_files_expanded;
        cx.notify();
    }

    pub fn set_on_open_library(
        &mut self,
        handler: Option<crate::UiWindowCallback>,
    ) {
        self.on_open_library = handler;
    }

    pub(super) fn bump_scope_rev(&mut self) {
        self.scope_rev = self.scope_rev.wrapping_add(1);
        self.cached_deliverable_count.set(None);
    }

    pub(super) fn invalidate_deliverable_count_cache(&mut self) {
        self.deliverables_rev = self.deliverables_rev.wrapping_add(1);
        self.cached_deliverable_count.set(None);
    }

    /// Pushes snapshot-derived active session metadata into the drawer so
    /// Hub rendering avoids per-frame `AgentHandle` lock scans and avoids
    /// deep-cloning 10k-entry child-work vectors (`R09` / `A2-N1`).
    pub fn sync_read_context_quiet(
        &mut self,
        active_session_id: Option<String>,
        workspace_root: Option<String>,
        child_works: Arc<[flowy_agent::ChildWorkSummary]>,
    ) {
        let prev_session = self
            .synced_read_context
            .as_ref()
            .map(|ctx| &ctx.active_session_id);
        if prev_session != Some(&active_session_id) {
            self.read_context_rev = self.read_context_rev.wrapping_add(1);
            self.cached_deliverable_count.set(None);
        }
        self.synced_read_context = Some(SyncedReadContext {
            active_session_id,
            workspace_root,
            child_works,
        });
    }

    /// Arms a one-shot preview retention token for an explicit "Continue
    /// editing" click so a wide-mode switch to the source work keeps the exact
    /// same file preview open.
    #[cfg(test)]
    pub fn arm_keep_preview_for_revision(&mut self, target: PreviewKeepTarget) {
        self.pending_keep_preview = Some(target);
    }

    pub fn clear_pending_keep_preview(&mut self) {
        self.pending_keep_preview = None;
    }

    /// Applies `D06` drawer transition rules when switching between `Router`
    /// and a child `Work`:
    /// - Closed stays closed (while fencing any stale async state).
    /// - Narrow/overlay mode (`< 1040px`) closes the drawer on scope switch.
    /// - Wide mode stays open on the new scope and clears old previews and
    ///   inspectors unless `arm_keep_preview_for_revision` matched the exact
    ///   same file on the destination work.
    pub fn on_work_scope_changed(
        &mut self,
        next_scope: DrawerScope,
        workspace_width_px: f32,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let pending_keep = self.pending_keep_preview.take();
        let same_target = self.active_scope.same_target(&next_scope);
        if !same_target {
            self.recent_files.clear();
            self.preview_sources.clear();
        }
        if !self.drawer_open {
            let changed = self.active_scope != next_scope;
            if !same_target {
                let _ = self.reset_local();
            }
            self.active_scope = next_scope;
            if changed {
                self.bump_scope_rev();
            }
            return false;
        }
        if same_target {
            let changed = self.active_scope != next_scope;
            self.active_scope = next_scope;
            if changed {
                self.bump_scope_rev();
                self.refresh_drawer_metadata(cx);
                cx.notify();
            }
            return false;
        }
        let effective_width = if workspace_width_px > 0.0 {
            workspace_width_px
        } else {
            self.host.workspace_width_px
        };
        if crate::drawer::should_drawer_overlay(effective_width) {
            let close_popovers = self.reset_local();
            self.active_scope = next_scope;
            self.bump_scope_rev();
            cx.notify();
            return close_popovers;
        }
        let keep_preview = matches!(
            (next_scope.as_work(), &pending_keep),
            (Some(work), Some(target))
                if crate::drawer::hub::matches_preview_for_keep(
                    target,
                    &work.root_session_id,
                    &work.work_id,
                    self.preview_state.artifact_id.as_deref(),
                    self.preview_state.file.as_deref(),
                )
        );
        self.active_scope = next_scope;
        self.bump_scope_rev();
        self.generation = self.generation.wrapping_add(1);
        self.inspected_work = None;
        self.inspector_anchor = None;
        self.inspected_work_cache.clear();
        self.drawer_files_expanded = false;
        self.drawer_search_pending_clear = true;
        self.deliverables = None;
        self.deliverable_statuses.clear();
        self.stale_verify_artifact_path = None;
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        self.drawer_meta_task = None;
        self.invalidate_deliverable_count_cache();

        if keep_preview {
            self.retain_single_matching_preview_after_scope_switch(cx);
        } else {
            self.preview_state.clear();
            let stale_tabs: Vec<DrawerTabId> = self
                .drawer_deck
                .tabs()
                .iter()
                .filter(|tab| {
                    matches!(
                        tab,
                        DrawerTabId::FilePreview(_)
                            | DrawerTabId::WorkInspector(_)
                    )
                })
                .cloned()
                .collect();
            for tab in &stale_tabs {
                self.drawer_deck.close(tab);
            }
            if matches!(
                self.drawer_deck.active(),
                DrawerTabId::FilePreview(_) | DrawerTabId::WorkInspector(_)
            ) {
                self.drawer_deck.open_or_focus(DrawerTabId::Blank);
            }
        }
        self.refresh_drawer_metadata(cx);
        let close_popovers =
            matches!(self.host.popover, ActivePopover::DrawerDiagCopy);
        cx.notify();
        close_popovers
    }

    fn retain_single_matching_preview_after_scope_switch(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        let kept_key = self
            .preview_state
            .file
            .as_deref()
            .map(crate::ports::canonical_path_key)
            .filter(|key| !key.is_empty());
        let mut kept_tab: Option<DrawerTabId> = None;
        let mut stale_tabs: Vec<DrawerTabId> = Vec::new();
        for tab in self.drawer_deck.tabs() {
            match tab {
                DrawerTabId::FilePreview(path)
                    if kept_tab.is_none()
                        && kept_key.as_deref()
                            == Some(
                                crate::ports::canonical_path_key(
                                    &path.to_string_lossy(),
                                )
                                .as_str(),
                            ) =>
                {
                    kept_tab = Some(tab.clone());
                }
                DrawerTabId::FilePreview(_) | DrawerTabId::WorkInspector(_) => {
                    stale_tabs.push(tab.clone());
                }
                DrawerTabId::Blank
                | DrawerTabId::Team
                | DrawerTabId::TeamTask(_)
                | DrawerTabId::Deliverables
                | DrawerTabId::Steps
                | DrawerTabId::Diagnostics => {}
            }
        }
        for tab in &stale_tabs {
            self.drawer_deck.close(tab);
        }
        self.preview_state.copy_task = None;
        self.preview_state.copied_generation = None;
        let had_load_task = self.preview_state.task.take().is_some();
        let had_refresh_task = self.preview_state.refresh_task.take().is_some();

        let Some(target_tab) = kept_tab else {
            self.preview_state.clear();
            self.drawer_deck.open_or_focus(DrawerTabId::Blank);
            return;
        };
        self.drawer_deck.set_active(&target_tab);

        if let Some(file) = self.preview_state.file.clone() {
            let mode = self.preview_state.mode;
            let active_sheet = self.preview_state.active_sheet;
            let source = crate::drawer::PreviewSourceMeta {
                artifact_id: self.preview_state.artifact_id.clone(),
                source_root_session_id: self
                    .preview_state
                    .source_root_session_id
                    .clone(),
                source_work_id: self.preview_state.source_work_id.clone(),
                source_work_title: self.preview_state.source_work_title.clone(),
            };
            if had_load_task {
                self.start_preview_load_with_source(file, source, cx);
                self.preview_state.mode = mode;
                self.preview_state.active_sheet = active_sheet;
            } else {
                self.preview_sources.insert(file, source);
            }
        }
        if !had_load_task && had_refresh_task {
            self.check_active_preview_freshness(cx);
        }
    }

    pub fn open_work_inspector_local(
        &mut self,
        work: InspectedWork,
        cx: &mut Context<'_, Self>,
    ) {
        let was_open = self.drawer_open;
        let prev_ix = self.drawer_deck.active_index();
        let prev_tab = self.drawer_deck.active().clone();
        self.inspector_anchor = None;
        let work_id = work.tab_id();
        self.drawer_open = true;
        self.inspected_work_cache
            .insert(work_id.clone(), work.clone());
        self.inspected_work = Some(work);
        self.drawer_deck
            .open_or_focus(DrawerTabId::WorkInspector(work_id));
        self.record_drawer_tab_transition(was_open, prev_ix, &prev_tab);
        cx.notify();
    }

    pub fn open_work_inspector(
        &mut self,
        work: InspectedWork,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_work_inspector_local(work, cx);
        cx.emit(DrawerEvent::CloseAllPopovers);
        cx.emit(DrawerEvent::RefreshTraceCache);
    }

    pub fn close_drawer(&mut self, cx: &mut Context<'_, Self>) {
        if self.hide_local() {
            cx.emit(DrawerEvent::CloseAllPopovers);
        }
        cx.emit(DrawerEvent::RefreshTraceCache);
        cx.emit(DrawerEvent::DiagnosticsStateChanged);
        cx.notify();
    }

    pub fn hide_local(&mut self) -> bool {
        self.steps_drawer.clear_copy();
        self.drawer_open = false;
        self.drawer_resize = None;
        self.drawer_expanded = false;
        self.bump_width_spring_epoch();
        self.host.popover == ActivePopover::DrawerDiagCopy
    }

    pub(super) fn invalidate_content(&mut self, cx: &mut Context<'_, Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.drawer_meta_generation =
            self.drawer_meta_generation.wrapping_add(1);
        self.drawer_meta_task = None;
        self.drawer_search_pending_clear = true;
        self.deliverable_statuses.clear();
        self.deliverables = None;
        self.invalidate_deliverable_count_cache();
        self.preview_state.clear();
        self.recent_files.clear();
        self.preview_sources.clear();
        self.inspected_work = None;
        self.inspector_anchor = None;
        self.inspected_work_cache.clear();
        self.pending_keep_preview = None;
        for tab in self.drawer_deck.tabs().to_vec() {
            if matches!(
                tab,
                DrawerTabId::FilePreview(_) | DrawerTabId::WorkInspector(_)
            ) {
                self.drawer_deck.close(&tab);
            }
        }
        cx.notify();
    }

    pub fn deliverable_count(&self, cx: &App) -> usize {
        let active_session = self.cached_active_session_id();
        if let Some(work) = self.active_scope.as_work()
            && self
                .active_scope
                .matches_active_session(active_session.as_deref())
        {
            let feed = self.feed.read(cx);
            let feed_latest = feed.latest_deliverable_count();
            let feed_session_len = feed.session_artifacts().len();
            let cacheable = self.synced_read_context.is_some();
            if cacheable
                && let Some(cached) = self.cached_deliverable_count.get()
                && cached.scope_rev == self.scope_rev
                && cached.read_context_rev == self.read_context_rev
                && cached.deliverables_rev == self.deliverables_rev
                && cached.feed_latest_count == feed_latest
                && cached.feed_session_artifacts_len == feed_session_len
            {
                return cached.count;
            }
            #[cfg(test)]
            self.deliverable_count_recomputes
                .set(self.deliverable_count_recomputes.get() + 1);
            let all = feed.artifact_items();
            let delivered =
                crate::drawer::hub::scope::count_work_delivered_artifacts(
                    &all,
                    &work.root_session_id,
                    &work.work_id,
                    &work.delivered_artifact_ids,
                );
            let count = work.workspace_files.len() + delivered;
            if cacheable {
                self.cached_deliverable_count.set(Some(
                    DeliverableCountCache {
                        scope_rev: self.scope_rev,
                        read_context_rev: self.read_context_rev,
                        deliverables_rev: self.deliverables_rev,
                        feed_latest_count: feed_latest,
                        feed_session_artifacts_len: feed_session_len,
                        count,
                    },
                ));
            }
            return count;
        }
        self.feed.read(cx).latest_deliverable_count()
    }

    pub fn begin_drawer_resize(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let initial_w = if self.drawer_expanded {
            compute_drawer_width_expanded(
                self.host.workspace_width_px,
                self.drawer_width,
                true,
            )
            .min(DRAWER_MAX_W)
        } else {
            self.drawer_width
        };
        self.drawer_expanded = false;
        self.drawer_resize = Some(flowy_ui::PanelResizeDrag::new(
            position,
            initial_w,
            flowy_ui::PanelResizeEdge::Leading,
            DRAWER_MIN_W,
            DRAWER_MAX_W,
            DRAWER_DEFAULT_W,
        ));
        cx.notify();
    }

    pub fn update_drawer_resize(
        &mut self,
        event: &gpui::MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(drag) = self.drawer_resize.as_mut() {
            drag.width_at(event.position);
            cx.notify();
        }
    }

    pub fn finish_drawer_resize(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(drag) = self.drawer_resize.take() {
            self.drawer_width = clamp_drawer_preferred(drag.current_width);
            self.drawer_width_spring_epoch =
                self.drawer_width_spring_epoch.wrapping_add(1);
            cx.emit(DrawerEvent::DrawerWidthChanged(self.drawer_width));
            cx.notify();
        }
    }

    pub fn reset_drawer_width(&mut self, cx: &mut Context<'_, Self>) {
        self.drawer_resize = None;
        self.drawer_expanded = false;
        self.drawer_width = DRAWER_DEFAULT_W;
        cx.emit(DrawerEvent::DrawerWidthChanged(self.drawer_width));
        cx.notify();
    }

    pub fn render_child_work_row(
        &self,
        id: (&'static str, u64),
        work: &flowy_agent::ChildWorkSummary,
        parent_label: Option<&str>,
        a11y_action_label: Option<String>,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let weak = cx.entity().downgrade();
        let on_action: crate::router_works::RouterWorkActionHandler =
            Arc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |drawer, cx| {
                    match action {
                    crate::router_works::RouterWorkAction::OpenReceiptInspector(
                        receipt,
                    ) => {
                        drawer.open_work_inspector(
                            InspectedWork::Receipt(receipt),
                            cx,
                        );
                    }
                    other => cx.emit(DrawerEvent::RouterWorkAction(other)),
                }
                });
            });
        let full_access_label = self.i18n.t("chat.full_access");
        let ctx = crate::router_works::WorkRowContext {
            all_attentions_map: &self.host.all_attentions_map,
            i18n: &self.i18n,
            theme: self.theme,
            on_action: &on_action,
            full_access_roots: self.host.full_access_roots.as_ref(),
            full_access_label: full_access_label.as_str(),
        };
        crate::router_works::render_child_work_row(
            id,
            work,
            parent_label,
            a11y_action_label,
            &ctx,
        )
    }
}
