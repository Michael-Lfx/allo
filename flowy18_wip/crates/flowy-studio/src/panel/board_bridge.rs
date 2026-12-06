//! `StudioPanel` bridge to `Entity<flowy_board::BoardView>` (snapshot sync,
//! global/session navigation, and `BoardEvent` dispatch).

use super::{StudioEvent, StudioPanel, StudioSurface};
use gpui::Context;

impl StudioPanel {
    pub(crate) fn board_state<'a>(
        &self,
        cx: &'a gpui::App,
    ) -> &'a flowy_board::BoardState {
        self.board.read(cx).state()
    }

    pub(crate) fn update_board_state<R>(
        &self,
        cx: &mut Context<'_, Self>,
        f: impl FnOnce(&mut flowy_board::BoardState) -> R,
    ) -> R {
        self.board.update(cx, |board, cx| {
            let out = f(board.state_mut());
            cx.notify();
            out
        })
    }

    pub(crate) fn close_board_modal_state(&self, cx: &mut Context<'_, Self>) {
        self.update_board_state(cx, flowy_board::BoardState::close_modal);
    }

    pub(crate) fn close_board_drawer_state(&self, cx: &mut Context<'_, Self>) {
        self.update_board_state(
            cx,
            flowy_board::BoardState::close_action_drawer,
        );
    }

    pub(crate) fn clear_board_override_ack(&self, cx: &mut Context<'_, Self>) {
        self.update_board_state(cx, |s| s.override_ack_key = None);
    }

    /// Active model context window size from `catalog`, falling back to `256K`.
    #[must_use]
    pub(crate) fn active_context_window_tokens(&self) -> u64 {
        self.catalog
            .selected_model()
            .map(|m| m.context_window)
            .filter(|&w| w > 0)
            .unwrap_or(
                crate::board::context_report::DEFAULT_CONTEXT_WINDOW_TOKENS,
            )
    }

    /// Builds independent context reports for Router and every Child Work in `group`.
    pub(crate) fn build_session_context_reports(
        &self,
        group: &crate::ports::SessionBoardGroup,
    ) -> Vec<crate::board::context_report::AgentContextReport> {
        crate::board::context_report::build_session_context_reports(
            group,
            self.active_context_window_tokens(),
            self.installed_skills.len(),
            &self.i18n,
        )
    }

    /// Resolves the currently active single-session group when in `BoardScope::Session`.
    #[must_use]
    pub(crate) fn active_board_session_group(
        &self,
        cx: &gpui::App,
    ) -> Option<&crate::ports::SessionBoardGroup> {
        let sid = self.board_state(cx).selected_session_id()?;
        self.board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == sid)
    }

    fn build_board_data_snapshot(&self) -> flowy_board::BoardDataSnapshot {
        flowy_board::BoardDataSnapshot {
            snapshot: self.board_snapshot.clone(),
            credits: self.board_credits.clone(),
            context_window_tokens: self.active_context_window_tokens(),
            installed_skills_count: self.installed_skills.len(),
            retrying_delivery: self.retrying_delivery.is_some(),
            retrying_receipts: self.retrying_receipts.clone(),
            overriding_reports: self.overriding_reports.clone(),
            scope_popover_open: self.popover
                == super::ActivePopover::BoardScope,
            trace_filter: self.trace_filter,
            cached_diagnostics: self.cached_diagnostics.clone(),
            diag_expanded_turns: self.diagnostics_drawer.expanded_turns.clone(),
            diag_closing_turn: self.diagnostics_drawer.closing_turn,
            diag_expanded_spans: self.diagnostics_drawer.expanded_spans.clone(),
            diag_closing_span: self.diagnostics_drawer.closing_span.clone(),
            diag_focused_span_id: self
                .diagnostics_drawer
                .focused_span_id
                .clone(),
            diag_copied_span_id: self
                .diagnostics_drawer
                .copied_key
                .as_ref()
                .map(|(k, _)| k.clone()),
        }
    }

    /// Projects host-owned Progress Board data into [`flowy_board::BoardView`].
    pub(crate) fn sync_board_view(&self, cx: &mut Context<'_, Self>) {
        let data = self.build_board_data_snapshot();
        self.board.update(cx, |board, cx| board.sync_data(data, cx));
    }

    /// Projects host-owned Progress Board data without scheduling an extra
    /// `BoardView` notify (used right before rendering window-root modals).
    pub(crate) fn sync_board_view_quiet(&self, cx: &mut Context<'_, Self>) {
        let data = self.build_board_data_snapshot();
        self.board.update(cx, |board, _| {
            board.sync_data_quiet(data);
        });
    }

    /// Opens the Global Visual Board (`StudioSurface::Board`).
    pub fn open_board(&mut self, cx: &mut Context<'_, Self>) {
        let entering = self.surface != StudioSurface::Board;
        self.update_board_state(cx, |state| {
            state.close_action_drawer();
            if entering {
                state.close_modal();
                state.view_transition_epoch = 0;
            }
        });
        self.preview_state.clear();
        self.reset_drawer(cx);
        self.close_all_popovers();
        self.surface = StudioSurface::Board;
        self.refresh_board_snapshot(cx);
        self.update_board_state(cx, flowy_board::BoardState::scroll_to_top);
        cx.notify();
    }

    /// Opens the Progress Board focused on the current conversation's session view.
    pub(crate) fn open_board_for_current_session(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let target_sid = self
            .agent
            .active_session_id()
            .map(|id| self.agent.root_session_id(&id));
        self.open_board(cx);
        if let Some(sid) = target_sid {
            self.enter_board_session(sid, cx);
        }
    }

    /// Closes any active Board modal or transient override acknowledgement cleanly.
    pub fn close_board_drawer(&mut self, cx: &mut Context<'_, Self>) {
        let changed = self.update_board_state(cx, |state| {
            let had = state.active_modal.is_some()
                || state.override_ack_key.is_some();
            if had {
                state.close_action_drawer();
            }
            had
        });
        if changed {
            self.refresh_trace_cache(cx);
            cx.notify();
        }
    }

    /// The refactored Progress Board routes in-place and never mounts a
    /// canvas-replacing modal slide drawer.
    #[must_use]
    pub const fn has_board_drawer(&self) -> bool {
        false
    }

    /// Switches back to Global overview, closes scope popover, and scrolls to top.
    pub(crate) fn enter_board_global(&mut self, cx: &mut Context<'_, Self>) {
        if self.popover == super::ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        let (dim, month) = self.update_board_state(cx, |state| {
            state.enter_global();
            (state.granularity.to_consumption_dim(), state.calendar_ym())
        });
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            cx.emit(StudioEvent::RefreshBoardCredits { dim, month });
        }
        self.sync_board_view(cx);
        cx.notify();
    }

    /// Enters Single-Session scope, scrolls to top, and requests any missing
    /// per-turn cloud credits for tracked turns when JWT is signed in.
    pub(crate) fn enter_board_session(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.popover == super::ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        let exists = self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id);
        if !exists {
            self.refresh_board_snapshot(cx);
        }
        let tracked_to_fetch: Vec<String> = self
            .board_snapshot
            .sessions
            .iter()
            .find(|g| g.session_id == session_id)
            .map_or_default(|group| {
                group
                    .turn_usage_index
                    .tracked_turn_ids
                    .iter()
                    .filter(|tid| {
                        !self.board_credits.turn_usage.contains_key(*tid)
                            && !self
                                .board_credits
                                .turn_usage_loading
                                .contains(*tid)
                            && !self
                                .board_credits
                                .turn_usage_errors
                                .contains(*tid)
                    })
                    .cloned()
                    .collect()
            });

        if !self
            .board_snapshot
            .sessions
            .iter()
            .any(|g| g.session_id == session_id)
        {
            self.update_board_state(cx, flowy_board::BoardState::enter_global);
            self.sync_board_view(cx);
            cx.notify();
            return;
        }

        self.update_board_state(cx, |state| state.enter_session(session_id));
        self.preview_state.clear();
        if self.board_credits.billing_mode.supports_full_billing() {
            for turn_id in tracked_to_fetch {
                cx.emit(StudioEvent::FetchTurnUsage { turn_id });
            }
        }
        self.sync_board_view(cx);
        cx.notify();
    }

    /// Updates the persistent time granularity (`Day | Week | Month`) and
    /// triggers a cloud billing refresh when JWT is active.
    pub(crate) fn set_board_granularity(
        &self,
        granularity: flowy_board::BoardGranularity,
        cx: &mut Context<'_, Self>,
    ) {
        let updated = self.update_board_state(cx, |state| {
            if state.granularity == granularity {
                None
            } else {
                state.granularity = granularity;
                Some(state.calendar_ym())
            }
        });
        if let Some(month) = updated {
            if self.board_credits.billing_mode.supports_full_billing() {
                cx.emit(StudioEvent::RefreshBoardCredits {
                    dim: granularity.to_consumption_dim(),
                    month,
                });
            }
            cx.notify();
        }
    }

    pub(super) fn handle_board_event(
        &mut self,
        event: flowy_board::BoardEvent,
        cx: &mut Context<'_, Self>,
    ) {
        use flowy_board::BoardEvent;
        match event {
            BoardEvent::EnterGlobal => self.enter_board_global(cx),
            BoardEvent::EnterSession(sid) => self.enter_board_session(sid, cx),
            BoardEvent::SetGranularity(gran) => {
                self.set_board_granularity(gran, cx);
            }
            BoardEvent::RefreshBoardCredits { dim, month } => {
                cx.emit(StudioEvent::RefreshBoardCredits { dim, month });
            }
            BoardEvent::RetryDailyCheckin => {
                cx.emit(StudioEvent::RetryDailyCheckin);
            }
            BoardEvent::FetchTurnUsage { turn_id } => {
                cx.emit(StudioEvent::FetchTurnUsage { turn_id });
            }
            BoardEvent::OpenSessionMenu {
                session_id,
                position,
            } => {
                cx.emit(StudioEvent::OpenSessionMenu {
                    session_id,
                    position,
                });
            }
            BoardEvent::ToggleScopePopover => {
                self.toggle_popover(super::ActivePopover::BoardScope);
                self.sync_board_view(cx);
                cx.notify();
            }
            BoardEvent::OpenSession(sid) => self.open_session(&sid, cx),
            BoardEvent::OpenChildWorkInParent {
                root_session_id,
                work_id,
                title,
            } => {
                self.open_child_work_in_parent(
                    &root_session_id,
                    &work_id,
                    title,
                    cx,
                );
            }
            BoardEvent::OpenAttentionTarget(target) => {
                self.open_attention_target(target, cx);
            }
            BoardEvent::OpenAgentTrace {
                agent_id,
                session_id,
                agent_title,
                role,
            } => {
                self.open_board_agent_trace(
                    agent_id,
                    session_id,
                    agent_title,
                    role,
                    cx,
                );
            }
            BoardEvent::OpenContextDetail {
                agent_id,
                session_id,
                focus_category,
            } => {
                self.open_board_context_detail(
                    agent_id,
                    session_id,
                    focus_category,
                    cx,
                );
            }
            BoardEvent::CloseModal => self.close_board_modal(cx),
            BoardEvent::NewTask => self.new_task(cx),
            BoardEvent::RetryDeadReceipt(receipt_id) => {
                self.retry_dead_receipt(&receipt_id, cx);
            }
            BoardEvent::RetryDeliveryForSession { session_id } => {
                self.retry_delivery_for_session(&session_id, None, cx);
            }
            BoardEvent::ConfirmOverrideForSession {
                owner_session_id,
                report_id,
                artifact_path,
            } => {
                self.confirm_override_for_session(
                    &owner_session_id,
                    &report_id,
                    &artifact_path,
                    cx,
                );
            }
            BoardEvent::SetTraceFilter(filter) => {
                self.trace_filter = filter;
                self.sync_board_view(cx);
                cx.notify();
            }
            BoardEvent::ToggleDiagnosticsTurn {
                turn_ix,
                currently_expanded,
            } => {
                self.toggle_diagnostics_turn(turn_ix, currently_expanded, cx);
            }
            BoardEvent::ToggleDiagnosticsSpan(span_id) => {
                self.toggle_diagnostics_span(span_id, cx);
            }
            BoardEvent::CopyDiagnosticsSpan(span_id) => {
                self.copy_diagnostics_span(span_id, cx);
            }
            BoardEvent::EmitNotice(key) => self.emit_notice(key, cx),
        }
    }
}
