//! Root `BoardView` entity, read-only data snapshot, outbound event protocol,
//! and shared view motion / role helpers for the Progress Board.

mod header;
mod permission_marker;
mod scope_popover;
pub(crate) use permission_marker::full_access_chip;
#[cfg(test)]
pub use scope_popover::scope_option_accessible_label;

use std::collections::HashSet;

use flowy_i18n::I18n;
use flowy_studio_ports::context_report::{
    AgentContextReport, ContextCategoryKind, DEFAULT_CONTEXT_WINDOW_TOKENS,
};
use flowy_studio_ports::credits::{BoardCreditsSnapshot, ConsumptionDim};
use flowy_studio_ports::{
    AgentPersonaRole, AttentionNavTarget, InvocationSpan, SessionBoardGroup,
    TraceFilter, WorkBoardSnapshot, local_tz_offset_secs, now_epoch_ms,
};
use flowy_ui as theme;
use gpui::{
    AnyElement, App, Context, ElementId, Entity, EventEmitter, Pixels, Point,
    Render, Subscription, Window, div, prelude::*,
};

use crate::state::{BoardGranularity, BoardModal, BoardState};

/// Read-only projection snapshot synced from the host shell into [`BoardView`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BoardDataSnapshot {
    pub snapshot: WorkBoardSnapshot,
    pub credits: BoardCreditsSnapshot,
    pub context_window_tokens: u64,
    pub installed_skills_count: usize,
    pub retrying_delivery: bool,
    pub retrying_receipts: HashSet<String>,
    pub overriding_reports: HashSet<String>,
    pub scope_popover_open: bool,
    pub trace_filter: TraceFilter,
    pub cached_diagnostics: Option<(String, Vec<InvocationSpan>)>,
    pub diag_expanded_turns: HashSet<usize>,
    pub diag_closing_turn: Option<usize>,
    pub diag_expanded_spans: HashSet<String>,
    pub diag_closing_span: Option<String>,
    pub diag_focused_span_id: Option<String>,
    pub diag_copied_span_id: Option<String>,
}

/// Outbound user-intent events emitted by [`BoardView`] to its host shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoardEvent {
    EnterGlobal,
    EnterSession(String),
    SetGranularity(BoardGranularity),
    RefreshBoardCredits {
        dim: ConsumptionDim,
        month: String,
    },
    RetryDailyCheckin,
    FetchTurnUsage {
        turn_id: String,
    },
    OpenSessionMenu {
        session_id: String,
        position: Point<Pixels>,
    },
    ToggleScopePopover,
    OpenSession(String),
    OpenChildWorkInParent {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    OpenAttentionTarget(AttentionNavTarget),
    OpenAgentTrace {
        agent_id: String,
        session_id: String,
        agent_title: String,
        role: AgentPersonaRole,
    },
    OpenContextDetail {
        agent_id: String,
        session_id: String,
        focus_category: ContextCategoryKind,
    },
    CloseModal,
    NewTask,
    RetryDeadReceipt(String),
    RetryDeliveryForSession {
        session_id: String,
    },
    ConfirmOverrideForSession {
        owner_session_id: String,
        report_id: String,
        artifact_path: String,
    },
    SetTraceFilter(TraceFilter),
    ToggleDiagnosticsTurn {
        turn_ix: usize,
        currently_expanded: bool,
    },
    ToggleDiagnosticsSpan(String),
    CopyDiagnosticsSpan(String),
    EmitNotice(Option<&'static str>),
}

/// Resolves effective motion policy combining theme setting and OS reduce-motion.
pub fn effective_motion_policy(
    policy: theme::MotionPolicy,
    cx: &App,
) -> theme::MotionPolicy {
    if cx.reduce_motion() {
        theme::MotionPolicy::Reduced
    } else {
        policy
    }
}

/// Window-keyed collapsible reveal container backed by `flowy_ui::motion`.
#[derive(gpui::IntoElement)]
pub struct KeyedCollapsibleReveal {
    pub state_key: ElementId,
    pub reveal_id: ElementId,
    pub expanded: bool,
    pub estimated_height: f32,
    pub policy: theme::MotionPolicy,
    pub content: AnyElement,
}

impl gpui::RenderOnce for KeyedCollapsibleReveal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let measured =
            window.use_keyed_state(self.state_key, cx, |_, _| 0.0_f32);
        let policy = effective_motion_policy(self.policy, cx);
        theme::motion::collapsible_reveal(
            self.reveal_id,
            self.expanded,
            measured,
            self.estimated_height,
            policy,
            self.content,
        )
    }
}

/// Localized role label key for one persona role.
#[must_use]
pub const fn persona_role_label_key(role: AgentPersonaRole) -> &'static str {
    match role {
        AgentPersonaRole::Lead => "board.role_lead",
        AgentPersonaRole::Data => "board.role_data",
        AgentPersonaRole::Researcher => "board.role_researcher",
        AgentPersonaRole::Qa => "board.role_qa",
        AgentPersonaRole::Security => "board.role_security",
        AgentPersonaRole::Designer => "board.role_designer",
        AgentPersonaRole::Docs => "board.role_docs",
        AgentPersonaRole::Engineer => "board.role_engineer",
        AgentPersonaRole::Operator => "board.role_operator",
        AgentPersonaRole::Helper => "board.role_helper",
    }
}

/// Independent GPUI view entity owning Progress Board UI state and rendering.
pub struct BoardView {
    pub(crate) ui: theme::UiContext,
    pub(crate) theme: theme::ResolvedTheme,
    pub(crate) i18n: I18n,
    pub(crate) board_state: BoardState,
    pub(crate) data: BoardDataSnapshot,
    _theme_sub: Subscription,
}

impl std::fmt::Debug for BoardView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BoardView")
            .field("scope", &self.board_state.scope)
            .field("granularity", &self.board_state.granularity)
            .field("modal", &self.board_state.active_modal)
            .field("sessions", &self.data.snapshot.sessions.len())
            .finish_non_exhaustive()
    }
}

impl EventEmitter<BoardEvent> for BoardView {}

impl Render for BoardView {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.board_canvas(window, cx)
    }
}

impl BoardView {
    /// Creates a new Progress Board entity subscribed to window theme updates.
    #[must_use]
    pub fn new(
        ui: theme::UiContext,
        i18n: I18n,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let resolved_theme = ui.snapshot(cx);
        let theme_sub = cx.observe(&ui.theme, |board, entity, cx| {
            board.theme = entity.read(cx).resolved();
            cx.notify();
        });
        Self {
            ui,
            theme: resolved_theme,
            i18n,
            board_state: BoardState::default(),
            data: BoardDataSnapshot::default(),
            _theme_sub: theme_sub,
        }
    }

    /// Updates the synced read-only snapshot in-place without calling `cx.notify()`.
    ///
    /// Used right before rendering window-root modals from a parent `Render`
    /// pass so the modal always reads fresh host data on the very first frame
    /// without scheduling a spurious extra frame. Returns `true` if changed.
    pub fn sync_data_quiet(&mut self, data: BoardDataSnapshot) -> bool {
        if self.data == data {
            false
        } else {
            self.data = data;
            true
        }
    }

    /// Replaces the synced read-only snapshot from the host shell and notifies
    /// only when the snapshot actually changed.
    pub fn sync_data(
        &mut self,
        data: BoardDataSnapshot,
        cx: &mut Context<'_, Self>,
    ) {
        if self.sync_data_quiet(data) {
            cx.notify();
        }
    }

    /// Replaces the active localization bundle and triggers a redraw.
    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    /// Borrows the internal [`BoardState`] machine.
    #[must_use]
    pub const fn state(&self) -> &BoardState {
        &self.board_state
    }

    /// Borrows the synced read-only [`BoardDataSnapshot`] (tests only).
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn data(&self) -> &BoardDataSnapshot {
        &self.data
    }

    /// Mutably borrows the internal [`BoardState`] machine.
    pub const fn state_mut(&mut self) -> &mut BoardState {
        &mut self.board_state
    }

    /// Returns the overlay scope identifier of the active Board modal, if any.
    #[must_use]
    pub fn active_modal_scope(&self) -> Option<&'static str> {
        self.board_state
            .active_modal
            .as_ref()
            .map(BoardModal::scope)
    }

    /// Renders the active window-root modal layer, if any.
    #[must_use]
    pub fn render_modal_layer(
        &self,
        board: &Entity<Self>,
        cx: &App,
    ) -> Option<AnyElement> {
        self.board_modal_layer(board, cx)
    }

    /// Renders the scope switcher popover listing Global overview and sessions.
    pub fn render_scope_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        self.board_scope_popover(cx)
    }

    pub(crate) const fn board_snapshot(&self) -> &WorkBoardSnapshot {
        &self.data.snapshot
    }

    pub(crate) const fn board_credits(&self) -> &BoardCreditsSnapshot {
        &self.data.credits
    }

    pub(crate) const fn active_context_window_tokens(&self) -> u64 {
        if self.data.context_window_tokens > 0 {
            self.data.context_window_tokens
        } else {
            DEFAULT_CONTEXT_WINDOW_TOKENS
        }
    }

    pub(crate) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub(crate) fn tf(&self, key: &str, args: &[(&str, &str)]) -> String {
        self.i18n.tf(key, args)
    }

    /// Resolves the currently active single-session group in `BoardScope::Session`.
    #[must_use]
    pub(crate) fn active_board_session_group(
        &self,
    ) -> Option<&SessionBoardGroup> {
        let sid = self.board_state.selected_session_id()?;
        self.data
            .snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == sid)
    }

    /// Builds independent context reports for Router and every Child Work.
    pub(crate) fn build_session_context_reports(
        &self,
        group: &SessionBoardGroup,
    ) -> Vec<AgentContextReport> {
        crate::context_report::build_session_context_reports(
            group,
            self.active_context_window_tokens(),
            self.data.installed_skills_count,
            &self.i18n,
        )
    }

    /// Root Progress Board surface canvas.
    fn board_canvas(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let snapshot = &self.data.snapshot;
        let now_ms = if snapshot.generated_at_ms > 0 {
            snapshot.generated_at_ms
        } else {
            now_epoch_ms()
        };
        let tz_offset_secs = if snapshot.generated_at_ms > 0 {
            snapshot.tz_offset_secs
        } else {
            local_tz_offset_secs()
        };

        let active_session = self.active_board_session_group();
        let header = self.render_board_sticky_header(active_session, cx);
        let body_content = match active_session {
            Some(group) => self.render_board_session_view(
                group,
                now_ms,
                tz_offset_secs,
                cx,
            ),
            None => self.render_board_global_view(now_ms, tz_offset_secs, cx),
        };
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let body_content = if self.board_state.view_transition_epoch > 0
            && theme::motion::travel_scale(policy) > 0.0
        {
            theme::motion::view_transition_reveal(
                (
                    "board-view-transition",
                    self.board_state.view_transition_epoch,
                ),
                self.board_state.view_transition_dir,
                policy,
                body_content,
            )
        } else {
            body_content
        };

        let scrollable_body =
            theme::scroll_area("board-main-scroll", &self.theme)
                .track_scroll(&self.board_state.board_scroll_handle)
                .a11y_label(self.t("a11y.scroll_board_main"))
                .flex_1()
                .min_w_0()
                .min_h_0()
                .h_full()
                .viewport_style({
                    let px_pad = self.theme.space(22.);
                    let py_top = self.theme.space(16.);
                    let py_bot = self.theme.space(28.);
                    move |v| v.px(px_pad).pt(py_top).pb(py_bot)
                })
                .child(body_content);

        let weak_board = cx.entity().downgrade();
        let root = div()
            .id("board-root")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .child(header)
            .child(theme::h_divider())
            .child(scrollable_body);

        theme::PrepaintBounds::new(root, move |bounds, cx| {
            let next_w = f32::from(bounds.size.width);
            if next_w >= 200.0 {
                let _ = weak_board.update(cx, |board, cx| {
                    if (board.board_state.board_width_px - next_w).abs() > 2.0 {
                        board.board_state.board_width_px = next_w;
                        cx.notify();
                    }
                });
            }
        })
        .into_any_element()
    }
}
