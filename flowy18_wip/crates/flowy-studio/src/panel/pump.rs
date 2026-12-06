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
        let telemetry_changed = self.agent.telemetry_revision()
            != self.diagnostics_cache.last_context_telemetry_revision;
        if structural_update || status_changed || telemetry_changed {
            self.refresh_board_snapshot(cx);
            if structural_update || status_changed {
                self.refresh_mention_threads();
            }
            self.last_trace_refresh = Some(std::time::Instant::now());
            if !status_changed {
                cx.notify();
            }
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
                // While streaming deltas, refresh an active single-session
                // board every 400ms (and global board every 1.2s) to stay
                // responsive without per-token rebuilds; idle sessions do 0.
                self.refresh_board_snapshot(cx);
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

    fn refresh_sent_prompt_history_cache(
        &mut self,
        session: Option<&str>,
        lines: &[flowy_agent::ChatLine],
    ) {
        use std::hash::{Hash, Hasher};

        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        let mut user_count = 0usize;
        for line in lines {
            let flowy_agent::ChatLine::User {
                message_id,
                text,
                submission,
            } = line
            else {
                continue;
            };
            user_count += 1;
            message_id.hash(&mut hasher);
            text.hash(&mut hasher);
            if let Some(sub) = submission {
                true.hash(&mut hasher);
                sub.text.hash(&mut hasher);
                let has_non_text = !sub.skills.is_empty()
                    || !sub.references.is_empty()
                    || !sub.attachments.is_empty()
                    || sub.quote.is_some();
                has_non_text.hash(&mut hasher);
            } else {
                false.hash(&mut hasher);
            }
        }
        let fingerprint = hasher.finish();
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
        let next_vec: Vec<crate::composer::QueuedFollowupBannerItem> =
            if let Some(sid) = session
                && self.agent.session_role(sid)
                    == flowy_agent::SessionRole::Router
            {
                let items = self.agent.pending_router_followups(sid);
                if items.is_empty() {
                    Vec::new()
                } else {
                    let fallback = self.t("chat.queued_message_fallback");
                    items
                        .into_iter()
                        .map(|item| {
                            let body =
                                crate::quote::strip_leading_skill_commands(
                                    &crate::quote::clean_user_message_body(
                                        &item.text,
                                        item.submission.as_ref(),
                                    ),
                                );
                            let raw = if body.trim().is_empty() {
                                item.text.trim()
                            } else {
                                body.trim()
                            };
                            let safe = crate::ports::redact_trace_text(raw);
                            let trimmed = safe.trim();
                            let preview = if trimmed.is_empty() {
                                fallback.clone()
                            } else {
                                crate::ports::clip_label(trimmed, 80)
                            };
                            crate::composer::QueuedFollowupBannerItem {
                                submission_id: item.submission_id,
                                preview,
                            }
                        })
                        .collect()
                }
            } else {
                Vec::new()
            };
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
        let history = self.agent.chat_history();
        self.refresh_sent_prompt_history_cache(
            session.as_deref(),
            &history.rows,
        );
        let queued_changed =
            self.refresh_queued_followups_cache(session.as_deref());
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

    pub(crate) fn format_duration_secs(&self, secs: u64) -> String {
        self.tf("chat.duration_secs", &[("n", &secs.max(1).to_string())])
    }

    pub(crate) fn working_label(
        &self,
        status: &flowy_agent::TurnStatus,
    ) -> String {
        match status {
            flowy_agent::TurnStatus::Error { message } => {
                status_error_label(message, &|key: &str| self.t(key))
            }
            flowy_agent::TurnStatus::Running => {
                let duration = self.agent.working_elapsed_secs().map_or_else(
                    || self.format_duration_secs(1),
                    |secs| self.format_duration_secs(secs),
                );
                if let Some(session_id) = self.agent.active_session_id()
                    && let Some(heartbeat) =
                        self.agent.session_heartbeat(&session_id)
                    && let Some(label) =
                        crate::pending_card::localize_heartbeat_action(
                            &heartbeat,
                            &|key: &str| self.t(key),
                        )
                {
                    return format!("{label} \u{00b7} {duration}");
                }
                self.tf("chat.working_for", &[("duration", &duration)])
            }
            other => self.t(other.key()),
        }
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
        self.pending_receipts = self.agent.pending_acceptances();
        self.visible_receipts = self.agent.visible_acceptances();
        self.dismissed_receipt_ids = self.agent.dismissed_receipt_ids();
        self.refresh_popover_works();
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
        self.cloud_ready = false;
        self.catalog_loading = false;
        self.catalog = flowy_agent::ProviderCatalog::new();
        self.tiers.clear();
        self.plan = flowy_agent::Plan::Free;
        self.credits = crate::CreditsViewState::Unavailable;
        self.board_credits
            .reset_for_mode(crate::BillingMode::SignedOut);
        self.pending_card_selected.clear();
        self.work_actions
            .update(cx, crate::work_action_runner::WorkActionRunner::reset);
        self.automation.update(
            cx,
            crate::automation_manager::AutomationManagerView::reset,
        );
        self.pending_card_focus = None;
        self.pending_card_scroll_target = None;
        self.pending_card_focus_target = None;
        self.stale_attention_notice = None;
        self.expanded_reason_keys.clear();
        self.revision_target = None;
        self.close_all_popovers();
        self.update_board_state(
            cx,
            flowy_board::BoardState::reset_for_sign_out,
        );
        self.reset_drawer(cx);
        self.workspace_availability.clear();
        self.diagnostics_cache.clear_all();
        // Apply disconnected config first so autonomous drain cannot claim new
        // receipts while we synchronously cancel in-flight work.
        let _ = self.agent.apply_config(disconnected);
        let mut busy = self.agent.busy_session_ids();
        if busy.is_empty()
            && let Some(active) = self.agent.active_session_id()
        {
            busy.push(active);
        }
        for session_id in busy {
            let _ = self
                .agent
                .cancel_task(flowy_agent::TaskTarget::Session(session_id));
        }
        for (receipt, state) in self.agent.visible_acceptances() {
            if matches!(
                state,
                flowy_agent::ReceiptState::Queued
                    | flowy_agent::ReceiptState::Running
                    | flowy_agent::ReceiptState::Retrying
            ) {
                let _ = self
                    .agent
                    .cancel_task(flowy_agent::TaskTarget::Receipt(receipt.id));
            }
        }
        self.sync_receipts();
        self.refresh_local_env();
        self.refresh_board_snapshot(cx);
        cx.notify();
    }
}

/// Error status stores an i18n key; older indices may still hold a raw message.
///
/// Never render either one verbatim: translate keys and mask raw text behind a
/// generic, localized error line.
pub(super) fn status_error_label(
    message: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    if message.starts_with("notice.") || message.starts_with("chat.") {
        t(message)
    } else {
        t("chat.status_error")
    }
}
