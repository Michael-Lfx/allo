//! `StudioPanel` bridge to `Entity<flowy_board::BoardView>` (snapshot sync,
//! global/session navigation, and `BoardEvent` dispatch).

use super::board_turn_usage;
use super::{StudioEvent, StudioPanel, StudioSurface};
use gpui::Context;

struct BoardSnapshotApplyTiming {
    queue_wait_ms: u128,
    projection_ms: u128,
}

struct BoardSnapshotApplyMeta {
    reason: crate::snapshot_coordinator::SnapshotRefreshReason,
    fingerprint: crate::snapshot_coordinator::SnapshotCollectFingerprint,
    generation: u64,
    sync_visible_turns: bool,
    timing: BoardSnapshotApplyTiming,
    coalesced_requests: u32,
}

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

    fn build_board_data_snapshot(
        &self,
        cx: &gpui::App,
    ) -> flowy_board::BoardDataSnapshot {
        let runner = self.work_actions.read(cx);
        let diag = &self.drawer.read(cx).diagnostics_drawer;
        flowy_board::BoardDataSnapshot {
            snapshot: self.board_snapshot.clone(),
            credits: self.board_credits.clone(),
            context_window_tokens: self.active_context_window_tokens(),
            installed_skills_count: self.installed_skills.len(),
            retrying_delivery: runner.retrying_delivery().is_some(),
            retrying_receipts: runner.retrying_receipts().clone(),
            overriding_reports: self.overriding_reports.clone(),
            scope_popover_open: self.popover
                == super::ActivePopover::BoardScope,
            trace_filter: self.trace_filter,
            cached_diagnostics: self
                .diagnostics_cache
                .cached_diagnostics
                .as_ref()
                .map(|(sid, rows)| (sid.clone(), (**rows).clone())),
            diag_expanded_turns: diag.expanded_turns.clone(),
            diag_closing_turn: diag.closing_turn,
            diag_expanded_spans: diag.expanded_spans.clone(),
            diag_closing_span: diag.closing_span.clone(),
            diag_focused_span_id: diag.focused_span_id.clone(),
            diag_copied_span_id: diag
                .copied_key
                .as_ref()
                .map(|(k, _)| k.clone()),
        }
    }

    /// Projects host-owned Progress Board data into [`flowy_board::BoardView`].
    pub(crate) fn sync_board_view(&self, cx: &mut Context<'_, Self>) {
        let data = self.build_board_data_snapshot(cx);
        self.board.update(cx, |board, cx| board.sync_data(data, cx));
    }

    /// Projects host-owned Progress Board data without scheduling an extra
    /// `BoardView` notify (used right before rendering window-root modals).
    pub(crate) fn sync_board_view_quiet(&self, cx: &mut Context<'_, Self>) {
        let data = self.build_board_data_snapshot(cx);
        self.board.update(cx, |board, _| {
            board.sync_data_quiet(data);
        });
    }

    fn prepare_board_surface(&mut self, cx: &mut Context<'_, Self>) {
        let entering = self.surface != StudioSurface::Board;
        self.update_board_state(cx, |s| {
            s.close_action_drawer();
            if entering {
                s.close_modal();
                s.view_transition_epoch = 0;
            }
        });
        self.clear_preview_state(cx);
        self.reset_drawer(cx);
        self.close_all_popovers();
        self.clear_isolated_memory_qa(cx);
        self.surface = StudioSurface::Board;
    }

    /// Opens the Global Visual Board (`StudioSurface::Board`).
    pub fn open_board(&mut self, cx: &mut Context<'_, Self>) {
        self.prepare_board_surface(cx);
        self.refresh_board_snapshot(cx);
        self.update_board_state(cx, flowy_board::BoardState::scroll_to_top);
        cx.notify();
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
        self.clear_preview_state(cx);
        if self.board_credits.billing_mode.supports_full_billing() {
            cx.emit(StudioEvent::RefreshBoardCredits { dim, month });
        }
        self.sync_visible_board_turn_usage(false, cx);
        self.sync_board_view(cx);
        cx.notify();
    }

    /// Enters Single-Session scope, scrolls to top, and requests per-turn credits.
    pub(crate) fn enter_board_session(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.popover == super::ActivePopover::BoardScope {
            self.close_all_popovers();
        }
        let contains = |sessions: &[crate::ports::SessionBoardGroup]| {
            sessions.iter().any(|g| g.session_id == session_id)
        };
        if !contains(&self.board_snapshot.sessions) {
            self.refresh_board_snapshot_with_sync(
                false,
                crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                cx,
            );
        }
        let found = contains(&self.board_snapshot.sessions);
        if found {
            self.update_board_state(cx, |s| s.enter_session(session_id));
            self.clear_preview_state(cx);
        } else {
            self.update_board_state(cx, flowy_board::BoardState::enter_global);
        }
        self.sync_visible_board_turn_usage(found, cx);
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
                if self.board_credits.billing_mode.supports_full_billing() {
                    let req = board_turn_usage::plan_manual_turn_usage_refresh(
                        &self.board_snapshot,
                        turn_id,
                    );
                    cx.emit(StudioEvent::SyncTurnUsage(req));
                }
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
            BoardEvent::NewTask => {
                if self.host_owns_shell_top_bar {
                    self.open_primary_router(cx);
                    let _ = self.fold_current_section(cx);
                } else {
                    self.new_task(cx);
                }
            }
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
                self.drawer.update(cx, |d, cx| {
                    d.toggle_diagnostics_turn(turn_ix, currently_expanded, cx);
                });
                self.sync_board_view(cx);
            }
            BoardEvent::ToggleDiagnosticsSpan(span_id) => {
                self.drawer.update(cx, |d, cx| {
                    d.toggle_diagnostics_span(span_id, cx);
                });
                self.sync_board_view(cx);
            }
            BoardEvent::CopyDiagnosticsSpan(span_id) => {
                self.sync_drawer_host_quiet(cx);
                self.drawer.update(cx, |d, cx| {
                    d.copy_diagnostics_span(span_id, cx);
                });
                self.sync_board_view(cx);
            }
            BoardEvent::EmitNotice(key) => self.emit_notice(key, cx),
        }
    }

    // ── Board Modals, Snapshots & Diagnostics/Trace Cache Bridges ───────────

    /// Overlay scope identifier of the active window-root Board/Chat modal, if any.
    #[must_use]
    pub fn active_board_modal_scope(
        &self,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        if self.dialogue_memory.read(cx).has_switch_confirm() {
            return Some(crate::dialogue_memory::MATTER_SWITCH_CONFIRM_SCOPE);
        }
        if self.dialogue_memory.read(cx).has_isolated_qa_confirm() {
            return Some(crate::dialogue_memory::ISOLATED_QA_CONFIRM_SCOPE);
        }
        let allowed =
            matches!(self.surface, StudioSurface::Board | StudioSurface::Chat);
        allowed
            .then(|| self.board.read(cx).active_modal_scope())
            .flatten()
    }

    /// Renders the active window-root Board/Chat modal layer, syncing the latest
    /// host snapshot quietly first so window-root mounts never render stale data.
    #[must_use]
    pub fn board_modal_layer(
        &self,
        cx: &mut Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if self.dialogue_memory.read(cx).has_switch_confirm() {
            return crate::dialogue_memory::DialogueMemoryController::render_switch_confirm_modal(
                &self.dialogue_memory,
                &self.i18n,
                self.theme,
                &self.ui,
                cx,
            );
        }
        if self.dialogue_memory.read(cx).has_isolated_qa_confirm() {
            return crate::dialogue_memory::DialogueMemoryController::render_isolated_qa_confirm_modal(
                &self.dialogue_memory,
                &self.i18n,
                self.theme,
                &self.ui,
                cx,
            );
        }
        if !matches!(self.surface, StudioSurface::Board | StudioSurface::Chat) {
            return None;
        }
        self.sync_board_view_quiet(cx);
        self.board.read(cx).render_modal_layer(&self.board, cx)
    }

    /// Opens the window-root `BoardModal::ContextDetail` modal (560px fixed
    /// height) for `session_id` / `agent_id` from Chat or Board surfaces.
    pub(crate) fn open_session_context_modal(
        &mut self,
        session_id: String,
        agent_id: String,
        focus_category: crate::board::context_report::ContextCategoryKind,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(self.surface, StudioSurface::Board | StudioSurface::Chat)
            || session_id.trim().is_empty()
        {
            return;
        }
        let root_sid = self.agent.root_session_id(&session_id);
        let target_agent = if agent_id.trim().is_empty() {
            flowy_board::ROUTER_AGENT_ID.to_owned()
        } else {
            agent_id
        };
        self.open_board_context_detail(
            target_agent,
            root_sid,
            focus_category,
            cx,
        );
    }

    /// Opens the window-root `BoardModal::AgentTrace` modal for `session_id`
    /// from Chat (right drawer) or Board surfaces and primes `cached_trace`.
    pub(crate) fn open_session_trace_modal(
        &mut self,
        session_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if !matches!(self.surface, StudioSurface::Board | StudioSurface::Chat)
            || session_id.trim().is_empty()
        {
            return;
        }
        let (agent_id, agent_title, role) =
            crate::board_projection::resolve_trace_modal_target(
                &self.board_snapshot,
                &self.agent,
                &session_id,
                &self.i18n,
            );
        self.open_board_agent_trace(
            agent_id,
            session_id,
            agent_title,
            role,
            cx,
        );
    }

    /// Opens the Progress Board Agent Execution Trace modal and primes `cached_trace`.
    pub(crate) fn open_board_agent_trace(
        &mut self,
        agent_id: String,
        session_id: String,
        agent_title: String,
        role: crate::ports::AgentPersonaRole,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.update_board_state(cx, |state| {
            state
                .trace_modal_scroll_handle
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
            state.open_agent_trace(
                agent_id,
                session_id.clone(),
                agent_title,
                role,
            );
        });
        self.refresh_trace_cache_for(&session_id);
        self.sync_board_view(cx);
        cx.notify();
    }

    /// Opens the Progress Board Context Usage Detail modal focused on `focus_category`.
    pub(crate) fn open_board_context_detail(
        &mut self,
        agent_id: String,
        session_id: String,
        focus_category: crate::board::context_report::ContextCategoryKind,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.update_board_state(cx, |state| {
            state.open_context_detail(agent_id, session_id, focus_category);
        });
        self.sync_board_view(cx);
        cx.notify();
    }

    /// Closes any active window-root Progress Board modal cleanly.
    pub fn close_board_modal(&mut self, cx: &mut Context<'_, Self>) {
        if self
            .update_board_state(cx, |state| state.active_modal.take().is_some())
        {
            self.refresh_trace_cache(cx);
            cx.notify();
        }
    }

    /// Forces an immediate board snapshot rebuild and notifies observers.
    pub fn refresh_board_now(&mut self, cx: &mut Context<'_, Self>) {
        self.refresh_board_snapshot_for_reason(
            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
            cx,
        );
        cx.notify();
    }

    /// Rebuilds the cached Visual Board snapshot from `AgentHandle`.
    /// Called strictly on structural `AgentUpdate`, project changes, or opening
    /// the Board — never per-token or inside `Render::render`.
    pub(crate) fn refresh_board_snapshot(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_board_snapshot_for_reason(
            crate::snapshot_coordinator::SnapshotRefreshReason::Unspecified,
            cx,
        );
    }

    pub(crate) fn refresh_board_snapshot_for_reason(
        &mut self,
        reason: crate::snapshot_coordinator::SnapshotRefreshReason,
        cx: &mut Context<'_, Self>,
    ) {
        self.refresh_board_snapshot_with_sync(true, reason, cx);
    }

    fn snapshot_collect_fingerprint(
        &self,
    ) -> crate::snapshot_coordinator::SnapshotCollectFingerprint {
        crate::snapshot_coordinator::SnapshotCollectFingerprint {
            live_session_count: self
                .agent
                .live_session_progress_snapshot()
                .sessions
                .len(),
            telemetry_revision: self.agent.telemetry_revision(),
            access_epoch: self.agent.context_generation(),
            task_revision: self.agent.router_task_revision(),
        }
    }

    #[cfg_attr(
        not(test),
        expect(
            clippy::needless_pass_by_ref_mut,
            reason = "synchronous test build applies snapshots through `cx`"
        )
    )]
    fn refresh_board_snapshot_with_sync(
        &mut self,
        sync_visible_turns: bool,
        reason: crate::snapshot_coordinator::SnapshotRefreshReason,
        cx: &mut Context<'_, Self>,
    ) {
        let fingerprint = self.snapshot_collect_fingerprint();
        if !self
            .snapshot_coordinator
            .should_run_full_collect(reason, fingerprint)
        {
            tracing::debug!(
                target: "flowy_studio::snapshot",
                snapshot_reason = reason.as_str(),
                coalesced = true,
                live_sessions = fingerprint.live_session_count,
                telemetry_revision = fingerprint.telemetry_revision,
                "skipped duplicate full board snapshot collect"
            );
            return;
        }

        #[cfg(not(test))]
        if self.board_snapshot_collect_inflight
            && self.board_snapshot_inflight_fingerprint == Some(fingerprint)
        {
            self.board_snapshot_collect_coalesced =
                self.board_snapshot_collect_coalesced.saturating_add(1);
            self.board_snapshot_pending_sync_visible |= sync_visible_turns;
            if reason > self.board_snapshot_active_reason {
                self.board_snapshot_active_reason = reason;
            }
            tracing::debug!(
                target: "flowy_studio::snapshot",
                snapshot_reason = reason.as_str(),
                coalesced_inflight = true,
                coalesced_requests = self.board_snapshot_collect_coalesced,
                generation = self.board_generation,
                "merged board snapshot collect into in-flight worker"
            );
            return;
        }

        self.board_generation = self.board_generation.wrapping_add(1);
        let generation = self.board_generation;
        self.board_snapshot_collect_inflight = true;
        self.board_snapshot_inflight_fingerprint = Some(fingerprint);
        self.board_snapshot_active_reason = reason;
        self.board_snapshot_pending_sync_visible = sync_visible_turns;
        self.board_snapshot_collect_coalesced = 0;
        self.snapshot_coordinator
            .begin_scheduled_collect(reason, fingerprint);

        #[cfg(test)]
        {
            let projection =
                crate::board_projection::build_board_snapshot_projection(
                    &self.agent,
                    &self.visible_receipts,
                    &self.i18n,
                    generation,
                    reason,
                );
            self.apply_board_snapshot_projection(
                projection,
                BoardSnapshotApplyMeta {
                    reason,
                    fingerprint,
                    generation,
                    sync_visible_turns,
                    timing: BoardSnapshotApplyTiming {
                        queue_wait_ms: 0,
                        projection_ms: 0,
                    },
                    coalesced_requests: 0,
                },
                cx,
            );
        }

        #[cfg(not(test))]
        {
            let queued_at = std::time::Instant::now();
            self.spawn_board_snapshot_worker(
                generation,
                reason,
                fingerprint,
                queued_at,
                cx,
            );
        }
    }

    #[cfg(not(test))]
    fn spawn_board_snapshot_worker(
        &self,
        generation: u64,
        reason: crate::snapshot_coordinator::SnapshotRefreshReason,
        fingerprint: crate::snapshot_coordinator::SnapshotCollectFingerprint,
        queued_at: std::time::Instant,
        cx: &Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        let visible_receipts = std::sync::Arc::clone(&self.visible_receipts);
        let i18n = self.i18n.clone();
        cx.spawn(async move |weak, cx| {
            let projection_started = std::time::Instant::now();
            let projection = cx
                .background_executor()
                .spawn(async move {
                    crate::board_projection::build_board_snapshot_projection(
                        &agent,
                        visible_receipts.as_slice(),
                        &i18n,
                        generation,
                        reason,
                    )
                })
                .await;
            let projection_ms = projection_started.elapsed().as_millis();
            let queue_wait_ms = queued_at.elapsed().as_millis();
            let _ = weak.update(cx, |panel, cx| {
                if generation != panel.board_generation {
                    tracing::debug!(
                        target: "flowy_studio::snapshot",
                        snapshot_reason = reason.as_str(),
                        generation,
                        latest_generation = panel.board_generation,
                        "discarded stale background board snapshot"
                    );
                    // The replacement worker owns the in-flight marker.
                    return;
                }
                let sync_visible_turns =
                    panel.board_snapshot_pending_sync_visible;
                let apply_reason = panel.board_snapshot_active_reason;
                let coalesced = panel.board_snapshot_collect_coalesced;
                // A structural request can replace every binding while keeping
                // both the live count and telemetry revision unchanged.
                if fingerprint.access_epoch != panel.agent.context_generation()
                    || fingerprint.task_revision != panel.agent.router_task_revision()
                    || (projection.read_snapshot.engine_ready
                        && projection.read_snapshot.active_session_id != panel.agent.active_session_id())
                    || coalesced > 0
                {
                    panel.board_snapshot_collect_inflight = false;
                    panel.board_snapshot_inflight_fingerprint = None;
                    panel.snapshot_coordinator.clear_inflight_collect();
                    panel.refresh_board_snapshot_with_sync(
                        sync_visible_turns,
                        crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                        cx,
                    );
                    return;
                }
                panel.apply_board_snapshot_projection(
                    projection,
                    BoardSnapshotApplyMeta {
                        reason: apply_reason,
                        fingerprint,
                        generation,
                        sync_visible_turns,
                        timing: BoardSnapshotApplyTiming {
                            queue_wait_ms,
                            projection_ms,
                        },
                        coalesced_requests: coalesced,
                    },
                    cx,
                );
                panel.board_snapshot_collect_inflight = false;
                panel.board_snapshot_inflight_fingerprint = None;
            });
        })
        .detach();
    }

    fn apply_board_snapshot_projection(
        &mut self,
        projection: crate::board_projection::BoardSnapshotProjection,
        meta: BoardSnapshotApplyMeta,
        cx: &mut Context<'_, Self>,
    ) {
        let apply_started = std::time::Instant::now();
        self.snapshot_coordinator.record_full_collect(
            meta.generation,
            meta.reason,
            meta.fingerprint,
        );
        self.board_snapshot = projection.snapshot;
        self.read_snapshot = projection.read_snapshot;
        if self.read_snapshot.task_board.as_ref().is_some_and(|board| {
            board.task_revision != self.agent.router_task_revision()
                || board.access_epoch != self.agent.context_generation()
        }) {
            self.read_snapshot.task_board = None;
        }
        self.read_snapshot_rev = self.read_snapshot_rev.wrapping_add(1);
        self.all_attentions_map = projection.all_attentions_map;
        self.board_work_progress = projection.work_progress;
        let surface = self.surface;
        let agent = &self.agent;
        let snapshot = &self.board_snapshot;
        let _ = self.update_board_state(cx, |state| {
            crate::board_projection::reconcile_board_state_for_snapshot(
                state, snapshot, surface, agent,
            )
        });
        self.refresh_popover_snapshot();
        self.diagnostics_cache.last_context_telemetry_revision =
            projection.observed_telemetry_revision;
        let window_tokens = self.active_context_window_tokens();
        self.diagnostics_cache
            .sync_active_context_reports_from_board_snapshot(
                &self.agent,
                &self.board_snapshot,
                window_tokens,
                self.installed_skills.len(),
                &self.i18n,
            );
        self.refresh_trace_cache(cx);
        self.last_board_refresh = Some(std::time::Instant::now());
        self.reconcile_turn_usage_after_snapshot(meta.sync_visible_turns, cx);
        tracing::debug!(
            target: "flowy_studio::snapshot",
            snapshot_reason = meta.reason.as_str(),
            snapshot_execution_context = "studio_panel_apply",
            snapshot_queue_wait_ms = meta.timing.queue_wait_ms,
            snapshot_projection_ms = meta.timing.projection_ms,
            snapshot_apply_ms = apply_started.elapsed().as_millis(),
            coalesced_requests = meta.coalesced_requests,
            generation = meta.generation,
            execution_thread = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_owned(),
            "applied full board snapshot on panel thread"
        );
        cx.notify();
    }

    pub(crate) fn reconcile_turn_usage_after_snapshot(
        &mut self,
        sync_visible_turns: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let reqs = board_turn_usage::plan_post_snapshot_turn_usage(
            &self.board_snapshot,
            &self.board_credits.turn_usage,
            &mut self.prev_active_turn_ids,
            self.board.read(cx).state().selected_session_id(),
            self.board_credits.billing_mode.supports_full_billing(),
            sync_visible_turns && self.surface == StudioSurface::Board,
        );
        for req in reqs {
            cx.emit(StudioEvent::SyncTurnUsage(req));
        }
    }

    /// Emits a bounded [`StudioEvent::SyncTurnUsage`] request for the active Board scope.
    pub fn sync_visible_board_turn_usage(
        &self,
        retry_failed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Board
            || !self.board_credits.billing_mode.supports_full_billing()
        {
            return;
        }
        if let Some(req) = board_turn_usage::plan_visible_board_turn_usage(
            &self.board_snapshot,
            &self.board_credits.turn_usage,
            self.board_state(cx).selected_session_id(),
            retry_failed,
        ) {
            cx.emit(StudioEvent::SyncTurnUsage(req));
        }
    }

    /// Cached count of sessions waiting for explicit user approval or recovery.
    #[must_use]
    pub const fn board_blocker_count(&self) -> usize {
        self.board_snapshot.kpi.blocker_sessions
    }

    /// Cached count of running/active sessions for dock badge alignment with
    /// `total_active_work_count`.
    #[must_use]
    pub const fn board_active_count(&self) -> usize {
        self.board_snapshot.kpi.running_sessions
    }

    #[must_use]
    pub(crate) fn active_trace_session_id(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        crate::diagnostics_cache::resolve_active_trace_session_id(
            self.surface,
            self.board_state(cx).active_modal.as_ref(),
        )
    }

    #[must_use]
    pub(crate) fn active_diagnostics_session_id(
        &self,
        cx: &gpui::App,
    ) -> Option<String> {
        let drawer = self.drawer.read(cx);
        crate::diagnostics_cache::resolve_active_diagnostics_session_id(
            self.surface,
            self.board_state(cx).active_modal.as_ref(),
            drawer.drawer_open,
            drawer.drawer_deck.active(),
            drawer.diagnostics_drawer.session_id.as_deref(),
            &self.agent,
        )
    }

    pub(crate) fn refresh_trace_cache_for(&mut self, session_id: &str) {
        self.diagnostics_cache.refresh_trace_for(
            &self.agent,
            session_id,
            &self.visible_receipts,
            &self.status,
        );
    }

    pub(crate) fn refresh_diagnostics_cache_for(&mut self, session_id: &str) {
        self.diagnostics_cache.refresh_diagnostics_for(
            &self.agent,
            session_id,
            &self.visible_receipts,
            &self.status,
        );
    }

    pub(crate) fn refresh_diagnostics_cache(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(session_id) = self.active_diagnostics_session_id(cx) else {
            self.diagnostics_cache.cached_diagnostics = None;
            self.drawer.update(cx, |d, _| {
                d.diagnostics_drawer.sync_stamp = None;
            });
            self.sync_drawer_host_quiet(cx);
            self.sync_board_view(cx);
            return;
        };
        self.refresh_diagnostics_cache_for(&session_id);
        self.sync_drawer_host_quiet(cx);
        self.sync_board_view(cx);
    }

    #[must_use]
    pub(crate) fn active_router_context_report(
        &self,
        active_sid: Option<&str>,
    ) -> Option<&crate::board::context_report::AgentContextReport> {
        self.diagnostics_cache
            .active_router_context_report(active_sid)
    }

    pub(crate) fn refresh_active_context_reports(&mut self) {
        let window_tokens = self.active_context_window_tokens();
        self.diagnostics_cache.refresh_active_context_reports(
            &self.agent,
            &self.visible_receipts,
            window_tokens,
            self.installed_skills.len(),
            &self.i18n,
        );
    }

    pub(crate) fn refresh_trace_cache(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(session_id) = self.active_trace_session_id(cx) {
            self.refresh_trace_cache_for(&session_id);
            self.sync_drawer_host_quiet(cx);
            self.sync_board_view(cx);
        } else {
            self.diagnostics_cache.clear_trace();
            self.refresh_diagnostics_cache(cx);
        }
    }

    /// Opens a conversation from sidebar/board, preserving and focusing its active
    /// attention target when one exists instead of blindly clearing card focus.
    pub fn open_session_focusing_attention(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let items = self.agent.session_attention_items(session_id);
        if let Some(top) = items.first() {
            self.open_attention_target(
                crate::AttentionNavTarget::from_item(top),
                cx,
            );
        } else {
            self.open_session(session_id, cx);
        }
    }

    pub(crate) fn open_task_target(
        &mut self,
        task_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let root_id = self.agent.root_session_id(task_id);
        if self.agent.session_role(task_id) == flowy_agent::SessionRole::Worker
        {
            let title = crate::board_projection::resolve_worker_title(
                &self.agent,
                &root_id,
                task_id,
                &self.i18n,
            );
            self.open_child_work_in_parent(&root_id, task_id, title, cx);
        } else {
            self.open_session(task_id, cx);
        }
    }

    /// Open the read-only worker detail.
    pub(crate) fn open_child_work_in_parent(
        &mut self,
        root_session_id: &str,
        worker_id: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.open_work_detail(root_session_id, worker_id, title, cx);
    }
}
