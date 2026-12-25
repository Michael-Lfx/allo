//! Background agent update pump, chat history refresh, and working-line sync.

use super::{StudioEvent, StudioPanel, StudioSurface, working_line_visible};
use flowy_agent::ReceiptState;
use gpui::Context;
use std::time::Duration;

const MAX_SENT_PROMPT_HISTORY: usize = 64;

pub fn extract_sent_prompt_history(
    lines: &[flowy_agent::ChatLine],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in lines {
        let flowy_agent::ChatLine::User {
            text, submission, ..
        } = line
        else {
            continue;
        };
        let body = crate::quote::strip_leading_skill_commands(
            &crate::quote::clean_user_message_body(text, submission.as_deref()),
        );
        let trimmed = body.trim();
        if trimmed.is_empty() || out.last().map(String::as_str) == Some(trimmed)
        {
            continue;
        }
        out.push(trimmed.to_owned());
    }
    if out.len() > MAX_SENT_PROMPT_HISTORY {
        let drain = out.len() - MAX_SENT_PROMPT_HISTORY;
        out.drain(..drain);
    }
    out
}

impl StudioPanel {
    pub(super) fn start_pump(&mut self, cx: &Context<'_, Self>) {
        self.pump = Some(cx.spawn(async move |weak, cx| {
            let mut last_clock = std::time::Instant::now();
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let ok = weak.update(cx, |panel, cx| {
                    if last_clock.elapsed() >= crate::motion::FAST_FADE {
                        last_clock = std::time::Instant::now();
                        panel.feed.update(
                            cx,
                            crate::feed::ChatFeed::tick_child_clocks,
                        );
                    }
                    let updates = panel.agent.drain_updates();
                    if !updates.is_empty() {
                        panel.process_agent_updates(updates, cx);
                    }
                    panel.sync_dialogue_memory_context(false, cx);
                    let elapsed = matches!(
                        panel.status,
                        flowy_agent::TurnStatus::Running
                    )
                    .then(|| panel.agent.working_elapsed_secs())
                    .flatten()
                    .filter(|&s| s >= 10);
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
            let first_init = !self.initialized;
            self.initialized = true;
            if self.host_owns_shell_top_bar
                && self.surface != StudioSurface::Board
            {
                self.surface = StudioSurface::Chat;
                // A persisted primary can outlive a cleared active selection.
                // Never create a session or override a user action during boot.
                if first_init
                    && !self.session_opened_by_user
                    && self.draft_workspace.is_none()
                    && !self.submission_pending
                    && self.composer.read(cx).is_editor_empty(cx)
                    && let Some(root) = self.agent.primary_router_id()
                    && self.agent.active_session_id().as_deref() != Some(&root)
                {
                    self.open_session(&root, cx);
                    self.session_opened_by_user = false;
                }
            } else if self.session_opened_by_user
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
            if let flowy_agent::AgentUpdate::PendingCardRaised {
                session_id,
                card_id,
            } = update
            {
                cx.emit(StudioEvent::PendingCardRaised {
                    session_id: session_id.clone(),
                    card_id: card_id.clone(),
                });
            }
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
        // The Router stays active while a Worker is open. Its status can
        // remain unchanged for the entire stream, including the last delta.
        if let Some(work_id) = self.work_stage.active_view.work_id()
            && updates.iter().any(|update| matches!(
                update, flowy_agent::AgentUpdate::Session { id } if id == work_id
            ))
        {
            cx.notify();
        }
        let prev_status = self.status.clone();
        let active_sid_for_skip = self.agent.active_session_id();
        let only_unrelated_sessions = !structural_update
            && !updates.is_empty()
            && active_sid_for_skip.as_deref().is_some_and(|active| {
                updates.iter().all(|u| {
                    matches!(
                        u,
                        flowy_agent::AgentUpdate::Session { id }
                            if id != active
                                && self.agent.root_session_id(id) != active
                    )
                })
            });
        if !only_unrelated_sessions {
            self.refresh_chat_using_state(cx, structural_update, false);
        }
        let status_changed = self.status != prev_status;
        let telemetry_revision = self.agent.telemetry_revision();
        let telemetry_changed = telemetry_revision
            != self.diagnostics_cache.last_context_telemetry_revision;

        if structural_update || status_changed {
            // Structural changes and lifecycle transitions can change the
            // global Board projection. Telemetry-only changes cannot.
            let reason = if updates
                .iter()
                .any(|u| matches!(u, flowy_agent::AgentUpdate::Initialized))
            {
                crate::snapshot_coordinator::SnapshotRefreshReason::StartupReconciliation
            } else {
                crate::snapshot_coordinator::SnapshotRefreshReason::StructuralAgentUpdate
            };
            self.refresh_board_snapshot_for_reason(reason, cx);
            if structural_update || status_changed {
                self.refresh_mention_threads();
            }
            self.last_trace_refresh = Some(std::time::Instant::now());
            if !status_changed {
                cx.notify();
            }
        } else {
            if telemetry_changed {
                // Consume the global revision without treating it as a reason
                // to rebuild every session. Live telemetry updates also queue
                // Session updates; resolve those to the active root so only
                // the active Router + its owned Workers are re-projected.
                self.diagnostics_cache.last_context_telemetry_revision =
                    telemetry_revision;
                let active_root = self
                    .agent
                    .active_session_id()
                    .map(|sid| self.agent.root_session_id(&sid));
                let active_context_updated =
                    active_root.as_deref().is_some_and(|root_id| {
                        updates.iter().any(|update| match update {
                            flowy_agent::AgentUpdate::Session { id } => {
                                self.agent.root_session_id(id) == root_id
                            }
                            _ => false,
                        })
                    });
                if active_context_updated {
                    self.refresh_active_context_reports();
                    if self.drawer.read(cx).is_open() {
                        self.sync_drawer_host_quiet(cx);
                    }
                    cx.notify();
                }

                // A trace modal may be focused on a non-active session. Keep
                // that cache fresh only when that exact session changed.
                if let Some(trace_sid) = self.active_trace_session_id(cx)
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
                    self.refresh_trace_cache(cx);
                    self.last_trace_refresh = Some(std::time::Instant::now());
                    cx.notify();
                }
            }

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
                self.refresh_popover_works(cx);
                cx.notify();
            }

            // A telemetry revision is a high-frequency signal. In particular,
            // do not let the Board's streaming throttle turn each telemetry
            // batch back into a full all-session snapshot. Non-telemetry
            // session updates retain the existing eventual-refresh behavior.
            if !telemetry_changed {
                let board_throttle = if self.surface == StudioSurface::Board
                    && self.board_state(cx).selected_session_id().is_some_and(
                        |sid| {
                            self.active_board_session_group(cx)
                                .is_some_and(|group| group.is_running)
                                || self
                                    .agent
                                    .busy_session_ids()
                                    .iter()
                                    .any(|b| b == sid)
                        },
                    ) {
                    Duration::from_millis(400)
                } else {
                    Duration::from_millis(1200)
                };
                if self.surface == StudioSurface::Board
                    && self
                        .last_board_refresh
                        .is_none_or(|last| last.elapsed() >= board_throttle)
                {
                    // Keep the existing bounded refresh for ordinary session
                    // updates while avoiding telemetry-triggered projections.
                    self.refresh_board_snapshot_for_reason(
                        crate::snapshot_coordinator::SnapshotRefreshReason::PumpThrottledBoard,
                        cx,
                    );
                    self.last_trace_refresh = Some(std::time::Instant::now());
                } else if let Some(trace_sid) = self.active_trace_session_id(cx)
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
                    self.refresh_trace_cache(cx);
                    self.last_trace_refresh = Some(std::time::Instant::now());
                    cx.notify();
                }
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

    pub(super) fn refresh_sent_prompt_history_cache(
        &mut self,
        session: Option<&str>,
        lines: &[flowy_agent::ChatLine],
    ) {
        let (user_count, fingerprint) =
            crate::composer_state::sent_prompt_history_fingerprint(lines);
        let same_key = self.cached_sent_prompts_key.as_ref().is_some_and(
            |(cached_sid, cached_count, cached_fp)| {
                cached_sid.as_deref() == session
                    && *cached_count == user_count
                    && *cached_fp == fingerprint
            },
        );
        if same_key {
            return;
        }
        self.cached_sent_prompts_key =
            Some((session.map(str::to_owned), user_count, fingerprint));
        let next: std::sync::Arc<[String]> = if session.is_some() {
            extract_sent_prompt_history(lines).into()
        } else {
            std::sync::Arc::from([])
        };
        if *self.cached_sent_prompts != *next {
            self.cached_sent_prompts = next;
        }
    }

    pub(super) fn refresh_queued_followups_cache(
        &mut self,
        session: Option<&str>,
    ) -> bool {
        let next_vec = crate::composer_state::build_queued_followups_items(
            &self.agent,
            session,
            &self.i18n,
        );
        if self.cached_queued_followups.as_ref() == next_vec.as_slice() {
            false
        } else {
            self.cached_queued_followups = next_vec.into();
            true
        }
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
                .workspace_availability
                .active_status
                .as_ref()
                .map(|(key, _)| key.as_str())
        {
            self.refresh_active_workspace_availability();
        }
        let session = self.agent.active_session_id();
        let suppress_trailing_stopped = session
            .as_deref()
            .and_then(|sid| self.agent.session_stop_handoff(sid))
            .is_some_and(|manifest| {
                crate::pending_card::stop_handoff_has_details(&manifest)
            });
        self.feed.update(cx, |feed, _| {
            feed.set_suppress_trailing_stopped(suppress_trailing_stopped);
        });
        let status = super::history_paging::fetch_active_history_window(
            self,
            session.as_deref(),
            cx,
        );
        if let Some(sid) = session.as_deref() {
            let needs_fold_sync = refresh_attention
                || status != self.status
                || self.fold_state_dirty
                || self.last_fold_sync_session.as_deref() != Some(sid)
                || (!status.is_busy() && self.pending_fold_active);
            if needs_fold_sync {
                self.sync_feed_fold_state(sid, cx);
            }
        } else if self.cached_can_fold
            || self.last_fold_sync_session.is_some()
            || self.pending_fold_active
            || self.fold_state_dirty
        {
            self.cached_can_fold = false;
            self.last_fold_sync_session = None;
            self.pending_fold_active = false;
            self.fold_state_dirty = false;
            self.feed.update(cx, |feed, cx| {
                feed.set_fold_state(None, Vec::new(), None, cx);
            });
        }
        let queued_changed =
            self.refresh_queued_followups_cache(session.as_deref());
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
        let schedule_verify_refresh =
            refresh_attention || status != self.status;
        if let Some(turn_attentions) = turn_attentions {
            self.feed.update(cx, |feed, cx| {
                feed.set_turn_attentions(turn_attentions, cx);
            });
        }
        self.drawer.update(cx, |drawer, cx| {
            drawer
                .clear_undo_targets_if_session_changed(session.as_deref(), cx);
        });
        if schedule_verify_refresh {
            self.verify_summary_refresh.schedule(
                &self.agent,
                session.as_deref(),
                &self.feed,
                &self.drawer,
                cx,
            );
        }
        self.sync_drawer_files(cx);
        if status == self.status {
            if self.status.is_busy() {
                // Propagate mid-turn tool/reasoning/writing heartbeat changes
                // immediately instead of waiting for the 1s elapsed-timer tick.
                // `WorkingIndicator::set_label` deduplicates unchanged text.
                self.refresh_working(cx);
            }
            if queued_changed {
                cx.notify();
            }
            if settle_stale_claim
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
        } else {
            let was_busy = self.status.is_busy();
            self.status = status;
            self.refresh_working(cx);
            self.refresh_diagnostics_cache(cx);
            cx.notify();
            if was_busy && !self.status.is_busy() {
                if self.agent.autonomous_drain() {
                    self.sync_receipts();
                } else {
                    // Legacy caller-driven drain path for deterministic unit tests.
                    self.refresh_pending_receipts(cx);
                }
                cx.emit(StudioEvent::TurnFinished);
                if matches!(
                    self.status,
                    flowy_agent::TurnStatus::Error { .. }
                        | flowy_agent::TurnStatus::DeliveryFailed
                ) {
                    cx.emit(StudioEvent::TurnFailed);
                }
            }
        }
        if !self.agent.autonomous_drain() && self.has_settled_claim() {
            // Re-check the settled level as well as the busy-to-idle edge above:
            // the edge can be observed before the receipt claim itself settles.
            self.refresh_pending_receipts(cx);
        }
    }

    pub(crate) fn refresh_working(&self, cx: &mut Context<'_, Self>) {
        let active_session = self.agent.active_session_id();
        let retrying_delivery = self.work_actions.read(cx).retrying_delivery();
        let retrying_current = retrying_delivery
            .is_some_and(|session| active_session.as_deref() == Some(session));
        // Queueing another prompt never replaces the active turn or its
        // confirmation card. A fast reply also wins over dispatch settlement.
        let running = matches!(self.status, flowy_agent::TurnStatus::Running);
        let sending = self.submission_pending
            && !self.status.is_busy()
            && !matches!(self.status, flowy_agent::TurnStatus::WaitingForUser);
        let mut elapsed = None;
        let mut waiting = false;
        let label = if retrying_current {
            self.t("chat.status_saving_files")
        } else if sending {
            self.t("chat.sending")
        } else if running {
            let feed = self.feed.read(cx);
            let heartbeat = active_session
                .as_deref()
                .and_then(|sid| self.agent.session_heartbeat(sid));
            let action = heartbeat.as_ref().map_or_else(
                || feed.active_tool_stage(),
                |hb| crate::composer_state::wait_action(&hb.current_action),
            );
            if feed.foreground_wait(action) {
                waiting = action == Some("chat.status_waiting_for_user");
                if !waiting {
                    elapsed = crate::composer_state::wait_duration(
                        self.agent.working_elapsed_secs(),
                        &self.i18n,
                    );
                }
                self.t(action.unwrap_or("chat.question_processing"))
            } else {
                String::new()
            }
        } else if working_line_visible(&self.status) {
            waiting =
                matches!(self.status, flowy_agent::TurnStatus::WaitingForUser);
            self.working_label(&self.status)
        } else {
            String::new()
        };
        let visible = !label.is_empty();
        let error = !sending
            && !retrying_current
            && matches!(
                self.status,
                flowy_agent::TurnStatus::Error { .. }
                    | flowy_agent::TurnStatus::DeliveryFailed
            );
        let retry = !sending
            && retrying_delivery.is_none()
            && matches!(self.status, flowy_agent::TurnStatus::DeliveryFailed);
        let retry_label = if retry {
            self.t("chat.retry_delivery")
        } else {
            String::new()
        };
        let error_actions = error.then(|| {
            (
                self.t("chat.copy_error"),
                self.t("chat.copied"),
                self.t("chat.inspect_error_detail"),
            )
        });
        self.working.update(cx, |working, cx| {
            working.set_label(label, visible, error, cx);
            working.set_progress(elapsed, waiting, cx);
            working.set_retry(retry, retry_label, cx);
            if let Some((copy_error_label, copied_label, inspect_error_label)) =
                error_actions
            {
                working.set_error_actions(
                    copy_error_label,
                    copied_label,
                    inspect_error_label,
                    cx,
                );
            }
        });
    }

    pub(crate) fn working_label(
        &self,
        status: &flowy_agent::TurnStatus,
    ) -> String {
        crate::composer_state::format_working_label(status, &self.i18n)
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

    /// Synchronizes both claimable pending receipts (for legacy tests/counts)
    /// and all non-terminal visible receipts (`Queued`/`Running`/`Retrying`/
    /// `Quarantined`/`Dead`) from the kernel's durable journal.
    pub(crate) fn sync_receipts(&mut self) {
        let (pending, visible) = self.agent.pending_and_visible_acceptances();
        self.pending_receipts = pending;
        self.visible_receipts = std::sync::Arc::new(visible);
        self.dismissed_receipt_ids = self.agent.dismissed_receipt_ids();
        self.work_stage.revisions.reconcile_from_live(
            &self.agent,
            &self.store_root,
            &self.visible_receipts,
        );
        self.refresh_popover_snapshot();
        if let Some(sid) = self.agent.active_session_id() {
            let root = self.agent.root_session_id(&sid);
            self.active_attentions = self
                .all_attentions_map
                .get(&root)
                .into_iter()
                .flatten()
                .filter(|item| root == sid || item.owner_session_id == sid)
                .cloned()
                .collect();
        } else {
            self.active_attentions.clear();
        }
    }

    /// Clears cloud credentials, stops any in-flight submission, applies the
    /// disconnected config (locking out autonomous drain), synchronously
    /// cancels all running sessions and non-terminal receipts, and resets UI v2
    /// overlays, filters, cache, and retry state on sign-out.
    pub fn prepare_for_sign_out(
        &mut self,
        disconnected: flowy_agent::LlmConfig,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(stop) = &self.submission_stop {
            stop.store(true, std::sync::atomic::Ordering::Release);
        }
        self.invalidate_submission(cx);
        self.history_window.invalidate_view();
        self.cached_can_fold = false;
        self.last_fold_sync_session = None;
        self.pending_fold_active = false;
        self.fold_state_dirty = true;
        self.last_synced_drawer_snapshot_rev.set(u64::MAX);
        self.feed.update(cx, |feed, cx| {
            feed.set_fold_state(None, Vec::new(), None, cx);
        });
        self.cloud_ready = false;
        self.catalog_loading = false;
        self.catalog = flowy_agent::ProviderCatalog::new();
        self.tiers.clear();
        self.plan = flowy_agent::Plan::Free;
        self.credits = crate::CreditsViewState::Unavailable;
        self.board_credits
            .reset_for_mode(crate::BillingMode::SignedOut);
        self.prev_active_turn_ids.clear();
        self.pending_card_selected.clear();
        self.work_actions
            .update(cx, crate::work_action_runner::WorkActionRunner::reset);
        self.pending_card_focus = None;
        self.pending_card_scroll_target = None;
        self.pending_card_focus_target = None;
        let was_work = self.work_stage.is_active();
        self.stash_active_view_draft(cx);
        self.work_stage.reset_to_router();
        self.work_stage.revisions =
            crate::work_stage::WorkRevisionLedger::default();
        self.revision_target = None;
        if was_work {
            self.clear_pending_composer_inputs();
            self.set_prompt_text("", cx);
        }
        self.stale_attention_notice = None;
        self.verify_summary_refresh
            .clear(&self.feed, &self.drawer, cx);
        self.expanded_reason_keys.clear();
        self.overriding_reports.clear();
        self.close_all_popovers();
        self.composer.update(cx, |composer, cx| {
            if was_work {
                composer.clear_transient_state();
                composer.sync_draft_context(
                    crate::composer::ComposerSurfaceMode::HomeDraft,
                    None,
                );
            }
            composer.flush_drafts();
            let _ = composer.clear_memory_preview(cx);
        });
        self.update_board_state(
            cx,
            flowy_board::BoardState::reset_for_sign_out,
        );
        self.reset_drawer(cx);
        self.workspace_availability.clear();
        self.diagnostics_cache.clear_all();
        // Advance service epoch, disconnect/unverify active route, clear
        // in-memory approvals/inboxes/titles, apply disconnected config, and
        // synchronously cancel running sessions & non-terminal receipts.
        let _ = self.agent.prepare_for_service_switch(disconnected);
        self.dialogue_memory.update(
            cx,
            crate::dialogue_memory::DialogueMemoryController::reset_for_sign_out,
        );
        self.sync_receipts();
        self.refresh_local_env();
        self.refresh_board_snapshot_for_reason(
            crate::snapshot_coordinator::SnapshotRefreshReason::HostResync,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn copy_active_turn_error(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let raw = match &self.status {
            flowy_agent::TurnStatus::Error { message }
                if !message.trim().is_empty() =>
            {
                crate::ports::redact_diagnostic_payload(message)
            }
            flowy_agent::TurnStatus::DeliveryFailed => {
                self.t("chat.status_delivery_failed")
            }
            _ => crate::ports::redact_diagnostic_payload(
                &self.working_label(&self.status),
            ),
        };
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(raw));
        self.working.update(cx, |working, cx| {
            working.mark_error_copied(cx);
        });
        self.emit_notice(Some("chat.copied"), cx);
    }

    pub(crate) fn handle_inspect(
        &mut self,
        req: crate::ports::InspectRequest,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::ports::{DiagnosticsSubView, InspectRequest};
        match req {
            InspectRequest::FilePreview { path } => {
                self.open_drawer_file_preview(
                    path.to_string_lossy().into_owned(),
                    cx,
                );
            }
            InspectRequest::Work { work_id } => {
                let title = self
                    .drawer
                    .read(cx)
                    .active_session_child_works_shared()
                    .iter()
                    .find(|w| w.work_id == work_id)
                    .map_or_else(
                        || self.t("chat.bg_task_fallback"),
                        |w| w.title.clone(),
                    );
                self.open_work_inspector(
                    crate::drawer::InspectedWork::Session {
                        id: work_id,
                        title,
                    },
                    cx,
                );
            }
            InspectRequest::Diagnostics {
                session_id,
                sub_view,
                filter,
                focus,
            } => {
                self.close_all_popovers();
                if let Some(next_filter) = filter {
                    self.trace_filter = next_filter;
                }
                if sub_view == DiagnosticsSubView::Context {
                    self.diagnostics_cache.cached_active_context_reports = None;
                }
                self.sync_drawer_host_quiet(cx);
                let needs_ctx = self.drawer.update(cx, |d, cx| {
                    d.diagnostics_drawer.session_id = session_id;
                    d.diagnostics_drawer.sub_view = sub_view;
                    d.open_drawer_tab_local(
                        crate::drawer::DrawerTabId::Diagnostics,
                        cx,
                    )
                });
                if needs_ctx {
                    self.refresh_active_context_reports();
                }
                self.refresh_trace_cache(cx);
                self.drawer.update(cx, |d, cx| {
                    d.apply_diagnostics_focus(focus);
                    cx.notify();
                });
                self.sync_board_view(cx);
                cx.notify();
            }
        }
    }

    pub(super) fn sync_drawer_undo_on_open(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.verify_summary_refresh.schedule_if_drawer_stale(
            &self.agent,
            &self.feed,
            &self.drawer,
            cx,
        );
    }
}

#[cfg(test)]
pub(super) use crate::composer_state::status_error_label;
