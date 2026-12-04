//! Explicit UI state machine for the Progress Board (`StudioSurface::Board`).
//!
//! Keeps scope routing, time granularity, metric/filter toggles, calendar month
//! selection, multi-agent context selection, and window-root Trace modal state
//! cleanly separated so switching scope ALWAYS resets the main scroll container
//! to top and clears transient overlays.

use std::collections::HashSet;

use chrono::{Datelike, Local};
use gpui::{ScrollHandle, point, px};

use crate::ConsumptionDim;
use crate::board::context_report::ContextCategoryKind;
use crate::ports::{AgentPersonaRole, SessionBoardGroup};

/// Minimum board content width (px) before stacking two-column bands into one.
pub const BOARD_WIDE_MIN_W: f32 = 920.0;

/// Sentinel agent id representing the root Router inside a session view.
pub const ROUTER_AGENT_ID: &str = "router";

/// Active Board view scope: account-wide Global overview or one Session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum BoardScope {
    #[default]
    Global,
    Session(String),
}

/// Persistent time granularity across KPI sparklines and activity trends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BoardGranularity {
    #[default]
    Day,
    Week,
    Month,
}

impl BoardGranularity {
    #[must_use]
    pub const fn to_consumption_dim(self) -> ConsumptionDim {
        match self {
            Self::Day => ConsumptionDim::Day,
            Self::Week => ConsumptionDim::Week,
            Self::Month => ConsumptionDim::Month,
        }
    }
}

/// Active data series displayed on the Activity Heatmap / Period Bars card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ActivityMetric {
    #[default]
    Credits,
    Tasks,
    Deliverables,
}

/// Sub-tab inside Band 3 Card 2 (`Deliverable Formats` vs `Top Skills / MCP`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliverableSubTab {
    #[default]
    Formats,
    Skills,
}

/// Filter tabs inside Band 5 (`Recent Credits Ledger`, `FlowyCloudJwt` only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LedgerFilter {
    #[default]
    All,
    Consume,
    Grant,
}

/// Filter tabs inside Band 4 (`Multi-Task Status` list).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionStatusFilter {
    #[default]
    All,
    Attention,
    Running,
    Done,
}

/// Visual mode inside the Single-Session Hero Execution Topology card.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TopologyViewMode {
    #[default]
    OrchestrationTree,
    Gantt,
}

/// Active window-root modal launched from the Progress Board (`flowy_ui::ModalShell`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardModal {
    AgentTrace {
        agent_id: String,
        session_id: String,
        agent_title: String,
        role: AgentPersonaRole,
    },
    ContextDetail {
        agent_id: String,
        session_id: String,
        focus_category: ContextCategoryKind,
    },
}

impl BoardModal {
    #[must_use]
    pub const fn scope(&self) -> &'static str {
        match self {
            Self::AgentTrace { .. } => "board-agent-trace",
            Self::ContextDetail { .. } => "board-context-detail",
        }
    }
}

/// Pure predicate deciding wide multi-column vs stacked single-column layout.
#[must_use]
pub fn is_wide_board_layout(board_width_px: f32) -> bool {
    board_width_px >= BOARD_WIDE_MIN_W
}

/// Pure session filter predicate shared by `global_view` and tests.
#[must_use]
pub const fn matches_session_status_filter(
    group: &SessionBoardGroup,
    filter: SessionStatusFilter,
) -> bool {
    if group.archived {
        return false;
    }
    match filter {
        SessionStatusFilter::All => true,
        SessionStatusFilter::Attention => group.has_blocker || group.has_error,
        SessionStatusFilter::Running => group.is_running,
        SessionStatusFilter::Done => {
            !group.has_blocker && !group.has_error && !group.is_running
        }
    }
}

/// Complete Progress Board UI state owned by `StudioPanel`.
#[derive(Clone, Debug)]
pub struct BoardState {
    pub scope: BoardScope,
    pub granularity: BoardGranularity,
    pub activity_metric: ActivityMetric,
    pub deliverable_sub_tab: DeliverableSubTab,
    pub ledger_filter: LedgerFilter,
    pub session_status_filter: SessionStatusFilter,
    /// Whether the full-width Multi-Task Status card is expanded past its
    /// default 5-row preview.
    pub tasks_expanded: bool,
    pub topology_view: TopologyViewMode,
    /// Selected agent in Single-Session view (`"router"` or child `work_id`).
    pub selected_agent_id: String,
    /// Active window-root Board modal (`AgentTrace` or `ContextDetail`).
    pub active_modal: Option<BoardModal>,
    /// Whether finished child Works (`>= 3` alongside active Works) are expanded
    /// in the Single-Session topology graph.
    pub finished_works_expanded: bool,
    /// Active year/month/day on the automatic check-in calendar.
    pub cal_year: i32,
    pub cal_month: u32,
    pub cal_selected_day: Option<u32>,
    /// Expanded turn IDs inside the single-session per-turn credits ledger.
    pub expanded_turn_ids: HashSet<String>,
    /// Whether the collapsible single-session per-turn ledger is expanded.
    pub show_turn_ledger: bool,
    /// Two-step override confirmation bound to `"{report_id}:{artifact_path}"`.
    pub override_ack_key: Option<String>,
    /// Persisted scroll handle for the main Board body (reset on scope switch).
    pub board_scroll_handle: ScrollHandle,
    /// Persisted scroll handle for the fixed-height `224px` credits ledger.
    pub ledger_scroll_handle: ScrollHandle,
    /// Persisted scroll handle for the `.contain_scroll()` `AgentTrace` modal list.
    pub trace_modal_scroll_handle: ScrollHandle,
    /// Latest measured width of the Board root via `PrepaintBounds`.
    pub board_width_px: f32,
    /// Latest measured width of the Activity Heatmap stage via `PrepaintBounds`.
    pub heatmap_width_px: f32,
    /// Monotonic counter incremented whenever scope switch triggers scroll-to-top.
    pub scroll_reset_count: u64,
    /// Active view transition epoch (`> 0` when a genuine scope switch occurred).
    pub view_transition_epoch: u64,
    /// Horizontal slide direction (`+1.0` forward into Session, `-1.0` back to Global).
    pub view_transition_dir: f32,
    /// Active agent-switch epoch (`> 0` when `selected_agent_id` switched).
    pub agent_switch_epoch: u64,
    pub(in crate::board) transition_seq: u64,
    pub(in crate::board) agent_switch_seq: u64,
}

impl Default for BoardState {
    fn default() -> Self {
        let now = Local::now();
        Self {
            scope: BoardScope::Global,
            granularity: BoardGranularity::Day,
            activity_metric: ActivityMetric::Credits,
            deliverable_sub_tab: DeliverableSubTab::Formats,
            ledger_filter: LedgerFilter::All,
            session_status_filter: SessionStatusFilter::All,
            tasks_expanded: false,
            topology_view: TopologyViewMode::OrchestrationTree,
            selected_agent_id: ROUTER_AGENT_ID.to_owned(),
            active_modal: None,
            finished_works_expanded: false,
            cal_year: now.year(),
            cal_month: now.month(),
            cal_selected_day: Some(now.day()),
            expanded_turn_ids: HashSet::new(),
            show_turn_ledger: false,
            override_ack_key: None,
            board_scroll_handle: ScrollHandle::new(),
            ledger_scroll_handle: ScrollHandle::new(),
            trace_modal_scroll_handle: ScrollHandle::new(),
            board_width_px: 1080.0,
            heatmap_width_px: 520.0,
            scroll_reset_count: 0,
            view_transition_epoch: 0,
            view_transition_dir: 1.0,
            agent_switch_epoch: 0,
            transition_seq: 0,
            agent_switch_seq: 0,
        }
    }
}

impl BoardState {
    /// Returns the currently scoped session id, if in Single-Session mode.
    #[must_use]
    pub const fn selected_session_id(&self) -> Option<&str> {
        match &self.scope {
            BoardScope::Global => None,
            BoardScope::Session(id) => Some(id.as_str()),
        }
    }

    /// Formats the active check-in calendar month as `YYYY-MM`.
    #[must_use]
    pub fn calendar_ym(&self) -> String {
        format!("{:04}-{:02}", self.cal_year, self.cal_month)
    }

    /// Resets the main board scroll viewport back to the top (`0, 0`).
    pub fn scroll_to_top(&mut self) {
        self.board_scroll_handle.set_offset(point(px(0.), px(0.)));
        self.scroll_reset_count = self.scroll_reset_count.wrapping_add(1);
    }

    /// Switches back to Global overview and scrolls to top.
    pub fn enter_global(&mut self) {
        let changed = self.scope != BoardScope::Global;
        self.scope = BoardScope::Global;
        ROUTER_AGENT_ID.clone_into(&mut self.selected_agent_id);
        self.active_modal = None;
        self.finished_works_expanded = false;
        self.show_turn_ledger = false;
        self.tasks_expanded = false;
        self.override_ack_key = None;
        if changed {
            self.transition_seq = self.transition_seq.wrapping_add(1);
            self.view_transition_epoch = self.transition_seq;
            self.view_transition_dir = -1.0;
            self.agent_switch_epoch = 0;
            self.scroll_to_top();
        }
    }

    /// Enters Single-Session view for `session_id` and scrolls to top.
    pub fn enter_session(&mut self, session_id: String) {
        let changed = self.selected_session_id() != Some(session_id.as_str());
        self.scope = BoardScope::Session(session_id);
        self.active_modal = None;
        if changed {
            ROUTER_AGENT_ID.clone_into(&mut self.selected_agent_id);
            self.finished_works_expanded = false;
            self.show_turn_ledger = false;
            self.expanded_turn_ids.clear();
            self.override_ack_key = None;
            self.transition_seq = self.transition_seq.wrapping_add(1);
            self.view_transition_epoch = self.transition_seq;
            self.view_transition_dir = 1.0;
            self.agent_switch_epoch = 0;
            self.scroll_to_top();
        }
    }

    /// Selects an agent for context reporting.
    pub fn select_agent(&mut self, agent_id: String) {
        if self.selected_agent_id != agent_id {
            self.selected_agent_id = agent_id;
            self.agent_switch_seq = self.agent_switch_seq.wrapping_add(1);
            self.agent_switch_epoch = self.agent_switch_seq;
        }
    }

    /// Clears transient board controls (override ack, active modal, and the
    /// agent switch epoch) when dismissing overlays or re-entering the board.
    /// The view transition epoch is kept: it keys the visible board body, so
    /// closing a modal must not rebuild descendant keyed state.
    pub fn close_action_drawer(&mut self) {
        self.override_ack_key = None;
        self.active_modal = None;
        self.agent_switch_epoch = 0;
    }

    /// Opens the Agent Execution Trace modal for one agent/session.
    pub fn open_agent_trace(
        &mut self,
        agent_id: String,
        session_id: String,
        agent_title: String,
        role: AgentPersonaRole,
    ) {
        self.active_modal = Some(BoardModal::AgentTrace {
            agent_id,
            session_id,
            agent_title,
            role,
        });
    }

    /// Opens the Context Usage Detail modal focused on `focus_category`.
    pub fn open_context_detail(
        &mut self,
        agent_id: String,
        session_id: String,
        focus_category: ContextCategoryKind,
    ) {
        self.active_modal = Some(BoardModal::ContextDetail {
            agent_id,
            session_id,
            focus_category,
        });
    }

    /// Closes any active Board modal cleanly.
    pub fn close_modal(&mut self) {
        self.active_modal = None;
    }

    /// Shifts the check-in calendar by `delta` months (`-1` or `+1`), clamping
    /// strictly at `(max_year, max_month)` so future months cannot be selected.
    pub fn shift_calendar_month(
        &mut self,
        delta: i32,
        max_year: i32,
        max_month: u32,
    ) -> Option<String> {
        let cur_total = self.cal_year * 12 + (self.cal_month.cast_signed() - 1);
        let max_total = max_year * 12 + (max_month.cast_signed() - 1);
        let next_total = cur_total + delta;
        if next_total > max_total || next_total < 2020 * 12 {
            return None;
        }
        self.cal_year = next_total.div_euclid(12);
        self.cal_month = (next_total.rem_euclid(12) + 1) as u32;
        self.cal_selected_day =
            if self.cal_year == max_year && self.cal_month == max_month {
                Some(Local::now().day())
            } else {
                Some(1)
            };
        Some(self.calendar_ym())
    }

    /// Toggles one turn row inside the single-session credits ledger.
    pub fn toggle_turn_row(&mut self, turn_id: String) {
        if !self.expanded_turn_ids.insert(turn_id.clone()) {
            self.expanded_turn_ids.remove(&turn_id);
        }
    }

    /// Reconciles active metric when billing mode changes away from JWT.
    #[must_use]
    pub const fn effective_activity_metric(
        &self,
        supports_full_billing: bool,
    ) -> ActivityMetric {
        if !supports_full_billing
            && matches!(self.activity_metric, ActivityMetric::Credits)
        {
            ActivityMetric::Tasks
        } else {
            self.activity_metric
        }
    }

    /// Clears transient user/session-scoped board state on sign-out.
    pub fn reset_for_sign_out(&mut self) {
        self.scope = BoardScope::Global;
        self.activity_metric = ActivityMetric::Tasks;
        ROUTER_AGENT_ID.clone_into(&mut self.selected_agent_id);
        self.active_modal = None;
        self.finished_works_expanded = false;
        self.show_turn_ledger = false;
        self.expanded_turn_ids.clear();
        self.override_ack_key = None;
        self.ledger_filter = LedgerFilter::All;
        self.session_status_filter = SessionStatusFilter::All;
        self.tasks_expanded = false;
        self.view_transition_epoch = 0;
        self.view_transition_dir = 1.0;
        self.agent_switch_epoch = 0;
    }
}
