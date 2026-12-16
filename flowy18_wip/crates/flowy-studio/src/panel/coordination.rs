//! `StudioPanel` thin view/action coordination bridging pure `RenderOnce` views
//! and `Entity<WorkActionRunner>` back onto `StudioPanel`.

use super::{StudioPanel, StudioSurface};
use flowy_agent::{
    AttentionItem, CancelOutcome, CardActionOutcome, CardSelection,
};
use gpui::{AnyElement, Context, IntoElement, Window, div};
use std::collections::HashMap;
use std::sync::Arc;

impl StudioPanel {
    // ── WorkActionRunner & Pending Cards ────────────────────────────────────

    pub(super) fn handle_work_action_outcome(
        &mut self,
        outcome: crate::work_action_runner::WorkActionOutcome,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::work_action_runner::WorkActionOutcome as O;
        match outcome {
            O::PendingCardResolved {
                session_id,
                root_session_id,
                card_id,
                result,
                updates,
            } => {
                self.process_agent_updates(updates, cx);
                let guard_key = (session_id.clone(), card_id.clone());
                match result {
                    Ok(()) => {
                        self.pending_card_selected.remove(&guard_key);
                        if self.pending_card_focus.as_deref()
                            == Some(card_id.as_str())
                        {
                            self.pending_card_focus = None;
                        }
                        self.refresh_chat(cx);
                        self.refresh_board_snapshot(cx);
                    }
                    Err(notice) => {
                        if notice == "notice.card_not_found" {
                            self.pending_card_selected.remove(&guard_key);
                        }
                        if crate::pending_card::card_resolve_should_surface_notice(
                            &self.agent,
                            &session_id,
                            &root_session_id,
                        ) {
                            self.emit_notice(Some(notice), cx);
                        }
                    }
                }
            }
            O::TaskCancelled { result, updates } => {
                self.process_agent_updates(updates, cx);
                match result {
                    Ok(
                        CancelOutcome::Cancelled
                        | CancelOutcome::AlreadySettled,
                    ) => {
                        self.sync_receipts();
                        self.refresh_chat(cx);
                        self.refresh_board_snapshot(cx);
                    }
                    Ok(CancelOutcome::FinalizingNotCancellable) => {
                        self.emit_notice(Some("notice.cancel_finalizing"), cx);
                    }
                    Err(error) => self.emit_notice(Some(error), cx),
                }
            }
            O::StopWorkCompleted {
                sync_receipts,
                result,
                updates,
            } => {
                self.process_agent_updates(updates, cx);
                match result {
                    Ok(res) if res.outcome == "finalizing_not_cancellable" => {
                        self.emit_notice(Some("notice.cancel_finalizing"), cx);
                    }
                    Ok(_) => {
                        if sync_receipts {
                            self.sync_receipts();
                        }
                        self.refresh_chat(cx);
                        self.refresh_board_snapshot(cx);
                    }
                    Err(error) => self.emit_notice(Some(error), cx),
                }
            }
            O::AttentionDismissed {
                event_key,
                result,
                updates,
            } => {
                self.process_agent_updates(updates, cx);
                match result {
                    Ok(()) => {
                        self.expanded_reason_keys.remove(&event_key);
                        self.sync_receipts();
                        self.refresh_chat(cx);
                        self.refresh_board_snapshot(cx);
                        cx.emit(super::StudioEvent::SessionsChanged);
                    }
                    Err(err) => self.emit_notice(Some(err), cx),
                }
            }
            O::DeadReceiptRetried { result, updates } => {
                self.process_agent_updates(updates, cx);
                match result {
                    Ok(outcome) => {
                        self.sync_receipts();
                        self.refresh_board_snapshot(cx);
                        if matches!(
                            outcome,
                            CardActionOutcome::ReceiptRequeued { .. }
                        ) {
                            self.emit_notice(None, cx);
                        }
                    }
                    Err(error) => self.emit_notice(Some(error), cx),
                }
            }
            O::DeliveryRetried { result, updates } => {
                self.process_agent_updates(updates, cx);
                if let Err(error) = result
                    && error != "chat.status_delivery_failed"
                {
                    self.emit_notice(Some(error), cx);
                }
                self.refresh_chat(cx);
                self.refresh_board_snapshot(cx);
                self.refresh_working(cx);
            }
        }
        cx.notify();
    }

    pub(crate) fn resolve_pending_card(
        &self,
        session_id: String,
        root_session_id: String,
        card_id: String,
        selection: CardSelection,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions.update(cx, |runner, cx| {
            runner.resolve_pending_card(
                agent,
                session_id,
                root_session_id,
                card_id,
                selection,
                cx,
            );
        });
    }

    fn handle_pending_card_action(
        &mut self,
        action: crate::pending_card::PendingCardAction,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::pending_card::PendingCardAction;
        match action {
            PendingCardAction::ToggleDisambigOption {
                session_id,
                card_id,
                object_id,
            } => {
                if self.work_actions.read(cx).is_session_resolving(&session_id)
                {
                    return;
                }
                let entry = self
                    .pending_card_selected
                    .entry((session_id, card_id))
                    .or_default();
                if let Some(pos) = entry.iter().position(|id| id == &object_id)
                {
                    entry.remove(pos);
                } else {
                    entry.push(object_id);
                }
                cx.notify();
            }
            PendingCardAction::ResolveCard {
                session_id,
                root_session_id,
                card_id,
                selection,
            } => {
                if self.work_actions.read(cx).is_session_resolving(&session_id)
                {
                    return;
                }
                let selection =
                    match crate::pending_card::prepare_card_selection(
                        &self.agent,
                        &session_id,
                        &root_session_id,
                        &card_id,
                        selection,
                    ) {
                        Ok(sel) => sel,
                        Err(notice) => {
                            self.emit_notice(Some(notice), cx);
                            return;
                        }
                    };
                self.resolve_pending_card(
                    session_id,
                    root_session_id,
                    card_id,
                    selection,
                    cx,
                );
            }
            PendingCardAction::OpenWorkInspector { session_id, title } => {
                self.open_work_inspector(
                    crate::drawer::InspectedWork::Session {
                        id: session_id,
                        title,
                    },
                    cx,
                );
            }
            PendingCardAction::ClearStaleAttentionNotice => {
                self.stale_attention_notice = None;
                cx.notify();
            }
            PendingCardAction::ToggleAttentionReason { event_key } => {
                if !self.expanded_reason_keys.remove(&event_key) {
                    self.expanded_reason_keys.insert(event_key);
                }
                cx.notify();
            }
            PendingCardAction::DismissAttention {
                root_session_id,
                event_key,
            } => {
                self.dismiss_attention(root_session_id, event_key, cx);
            }
            PendingCardAction::BeginWorkRevision {
                root_session_id,
                work_id,
                title,
            } => {
                self.begin_work_revision(&root_session_id, &work_id, title, cx);
            }
            PendingCardAction::RetryDeadReceipt { receipt_id } => {
                self.retry_dead_receipt(&receipt_id, cx);
            }
            PendingCardAction::RetryDelivery {
                session_id,
                submission_id,
            } => {
                self.retry_delivery_for_session(&session_id, submission_id, cx);
            }
        }
    }

    pub(crate) fn pending_cards_slot(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(session_id) = self.agent.active_session_id() else {
            return div().into_any_element();
        };
        let route_banner = self.route_confirmation_banner(&session_id, cx);
        let Some((
            routed_cards,
            child_titles,
            stale_notice,
            cardless_attentions,
        )) = crate::pending_card::collect_pending_slot_items(
            &self.agent,
            &session_id,
            self.stale_attention_notice.as_ref(),
            &self.active_attentions,
        )
        else {
            return route_banner.unwrap_or_else(|| div().into_any_element());
        };
        let runner = self.work_actions.read(cx);
        let props = crate::pending_card::PendingCardsSlotProps {
            routed_cards,
            child_titles,
            stale_notice,
            cardless_attentions,
            selected_options: self.pending_card_selected.clone(),
            resolving_sessions: runner.resolving_sessions(),
            focused_card_id: self.pending_card_focus.clone(),
            focus_handles: self.pending_card_focus_handles.clone(),
            expanded_reason_keys: self.expanded_reason_keys.clone(),
            dismissing_attentions: runner.dismissing_attentions().clone(),
            scroll_handle: self.pending_cards_scroll.clone(),
            i18n: self.i18n.clone(),
        };
        let weak = cx.entity().downgrade();
        let on_action: crate::pending_card::PendingCardActionHandler =
            Arc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |panel, cx| {
                    panel.handle_pending_card_action(action, cx);
                });
            });
        let cards_el =
            crate::pending_card::PendingCardsSlotView::new(props, on_action)
                .into_any_element();
        if let Some(banner) = route_banner {
            use gpui::{ParentElement as _, Styled as _};
            div()
                .flex()
                .flex_col()
                .w_full()
                .child(banner)
                .child(cards_el)
                .into_any_element()
        } else {
            cards_el
        }
    }

    pub(crate) fn stop_handoff_slot(&self) -> AnyElement {
        if !matches!(self.status, flowy_agent::TurnStatus::Stopped) {
            return div().into_any_element();
        }
        let Some(session_id) = self.agent.active_session_id() else {
            return div().into_any_element();
        };
        let Some(manifest) = self.agent.session_stop_handoff(&session_id)
        else {
            return div().into_any_element();
        };
        if !crate::pending_card::stop_handoff_has_details(&manifest) {
            return div().into_any_element();
        }
        crate::pending_card::StopHandoffView::new(manifest, self.i18n.clone())
            .into_any_element()
    }

    // ── Router Works Snapshot & Popovers ────────────────────────────────────

    /// Returns the most recently captured consistent read-only host snapshot
    /// (shared by Dock, Popover, and attention indicators with zero render-time locks).
    #[must_use]
    pub const fn read_snapshot(
        &self,
    ) -> &crate::board_projection::StudioReadSnapshot {
        &self.read_snapshot
    }

    pub(crate) fn refresh_popover_works(&mut self) {
        let inputs = self.agent.board_snapshot_inputs(&self.visible_receipts);
        let read_snapshot =
            crate::board_projection::StudioReadSnapshot::from_board_inputs(
                &inputs,
            );
        self.all_attentions_map =
            Arc::new(read_snapshot.session_attentions.clone());
        self.read_snapshot = read_snapshot;
        self.refresh_popover_snapshot();
    }

    pub(crate) fn refresh_popover_snapshot(&mut self) {
        let running_ids = self.background_running_session_ids();
        let visible_receipts = self.popover_visible_receipts(&running_ids);
        self.popover_works =
            crate::router_works::PopoverWorksSnapshot::from_read_snapshot(
                &self.read_snapshot,
                &running_ids,
                &visible_receipts,
                &self.i18n,
            );
        tracing::debug!(
            target: "flowy_studio::snapshot",
            current_works = self.popover_works.current_works.len(),
            other_works = self.popover_works.other_works.len(),
            current_receipts = self.popover_works.current_receipts.len(),
            other_receipts = self.popover_works.other_receipts.len(),
            "projected popover works from studio read snapshot"
        );
        self.last_popover_works_refresh = Some(std::time::Instant::now());
    }

    pub(crate) const fn show_anonymous_active_work(&self) -> bool {
        self.popover_works.show_anonymous_active_work(
            self.surface,
            self.status.is_busy() || self.submission_pending,
        )
    }

    pub(crate) const fn popover_total_count(&self) -> usize {
        self.popover_works
            .total_count_with_anonymous(self.show_anonymous_active_work())
    }

    pub(crate) fn router_bg_pill_summary(
        &self,
    ) -> Option<crate::router_works::BgPillSummary> {
        self.popover_works
            .pill_summary(self.show_anonymous_active_work(), &self.i18n)
    }

    fn router_work_action_handler(
        cx: &Context<'_, Self>,
    ) -> crate::router_works::RouterWorkActionHandler {
        let weak = cx.entity().downgrade();
        Arc::new(move |action, _window, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.handle_router_work_action(action, cx);
            });
        })
    }

    pub(super) fn handle_router_work_action(
        &mut self,
        action: crate::router_works::RouterWorkAction,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::router_works::RouterWorkAction;
        match action {
            RouterWorkAction::OpenReceiptInspector(receipt) => {
                self.open_work_inspector(
                    crate::drawer::InspectedWork::Receipt(receipt),
                    cx,
                );
            }
            RouterWorkAction::CancelReceipt { receipt_id } => {
                self.cancel_receipt(&receipt_id, cx);
            }
            RouterWorkAction::OpenAttentionTarget(target) => {
                self.open_attention_target(target, cx);
            }
            RouterWorkAction::OpenChildWorkInParent {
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
            RouterWorkAction::BeginWorkRevision {
                root_session_id,
                work_id,
                title,
            } => {
                self.begin_work_revision(&root_session_id, &work_id, title, cx);
            }
            RouterWorkAction::DismissAttention {
                root_session_id,
                event_key,
            } => {
                self.dismiss_attention(root_session_id, event_key, cx);
            }
            RouterWorkAction::StopSessionTurn { session_id } => {
                self.stop_session_turn(&session_id, cx);
            }
            RouterWorkAction::CancelChildWork {
                root_session_id,
                work_id,
            } => {
                self.cancel_child_work(&root_session_id, &work_id, cx);
            }
            RouterWorkAction::RetryDeadReceipt { receipt_id } => {
                self.retry_dead_receipt(&receipt_id, cx);
            }
            RouterWorkAction::StopAllConversationTasks => {
                self.stop_all_conversation_tasks(cx);
            }
            RouterWorkAction::StopSingleTarget(target) => {
                self.stop_single_target(&target, cx);
            }
        }
    }

    pub(crate) fn router_bg_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let receipt_owners =
            crate::router_works::resolve_receipt_owners_from_read_snapshot(
                &self.read_snapshot,
                &self.popover_works,
                &self.i18n,
            );
        crate::router_works::BgTasksPopoverView {
            snapshot: self.popover_works.clone(),
            all_attentions_map: (*self.all_attentions_map).clone(),
            receipt_owners,
            show_anonymous_active: self.show_anonymous_active_work(),
            i18n: self.i18n.clone(),
            on_action: Self::router_work_action_handler(cx),
        }
    }

    pub(crate) fn composer_stop_tasks_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let targets = self
            .agent
            .active_session_id()
            .as_deref()
            .map_or_default(|sid| self.agent.session_stop_targets(sid));
        crate::router_works::StopTasksPopoverView {
            targets,
            i18n: self.i18n.clone(),
            on_action: Self::router_work_action_handler(cx),
        }
    }

    // ── WorkActionRunner Forwarders & Attention Navigation ──────────────────

    pub(crate) fn stop_session_turn(
        &self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions
            .update(cx, |r, cx| r.stop_session_turn(agent, session_id, cx));
    }

    pub(crate) fn stop_router_reply_target(
        &self,
        router_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions.update(cx, |r, cx| {
            r.stop_router_reply_target(agent, router_id, cx);
        });
    }

    pub(crate) fn cancel_child_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions.update(cx, |r, cx| {
            r.cancel_child_work(agent, root_session_id, worker_id, cx);
        });
    }

    pub(crate) fn cancel_receipt(
        &self,
        receipt_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions
            .update(cx, |r, cx| r.cancel_receipt(agent, receipt_id, cx));
    }

    pub fn dismiss_attention(
        &self,
        session_id: String,
        event_key: String,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions.update(cx, |r, cx| {
            r.dismiss_attention(agent, session_id, event_key, cx);
        });
    }

    pub(crate) fn retry_dead_receipt(
        &self,
        receipt_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        self.work_actions
            .update(cx, |r, cx| r.retry_dead_receipt(agent, receipt_id, cx));
    }

    pub(crate) fn retry_delivery_for_session(
        &self,
        session_id: &str,
        submission_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let agent = self.agent.clone();
        let started = self.work_actions.update(cx, |r, cx| {
            r.retry_delivery_for_session(agent, session_id, submission_id, cx)
        });
        if started {
            self.refresh_working(cx);
            cx.notify();
        }
    }

    #[must_use]
    pub fn pending_card_focus_id(&self) -> Option<&str> {
        self.pending_card_focus.as_deref()
    }

    #[must_use]
    pub fn is_pending_card_focused(
        &self,
        card_id: &str,
        window: &Window,
    ) -> bool {
        self.pending_card_focus_handles
            .get(card_id)
            .is_some_and(|handle| handle.is_focused(window))
    }

    #[must_use]
    pub fn session_attention_map(
        &self,
    ) -> &HashMap<String, Vec<AttentionItem>> {
        &self.all_attentions_map
    }

    pub(crate) fn apply_pending_card_scroll_and_focus(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Chat {
            return;
        }
        let Some(active_sid) = self.agent.active_session_id() else {
            return;
        };
        let routed_cards = self.agent.root_pending_cards(&active_sid);
        if routed_cards.is_empty() {
            self.pending_card_scroll_target = None;
            self.pending_card_focus_target = None;
            return;
        }
        for routed in &routed_cards {
            let cid = routed.card.card_id();
            if !self.pending_card_focus_handles.contains_key(cid) {
                self.pending_card_focus_handles
                    .insert(cid.to_owned(), cx.focus_handle());
            }
        }
        if let Some(target_cid) = self.pending_card_scroll_target.clone() {
            if let Some(idx) = routed_cards
                .iter()
                .position(|c| c.card.card_id() == target_cid)
            {
                self.pending_cards_scroll.scroll_to_item(idx);
                if self.pending_cards_scroll.bounds_for_item(idx).is_none() {
                    let weak = cx.weak_entity();
                    window.on_next_frame(move |_, cx| {
                        let _ = weak.update(cx, |_, cx| cx.notify());
                    });
                    return;
                }
            }
            self.pending_card_scroll_target = None;
        }
        if let Some(focus_cid) = self.pending_card_focus_target.take()
            && let Some(handle) =
                self.pending_card_focus_handles.get(&focus_cid).cloned()
        {
            handle.focus(window, cx);
            window.defer(cx, move |window, cx| handle.focus(window, cx));
        }
    }

    fn clear_pending_card_focus(&mut self) {
        self.pending_card_focus = None;
        self.pending_card_scroll_target = None;
        self.pending_card_focus_target = None;
    }

    fn focus_root_session_for_attention(
        &mut self,
        root_session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent.active_session_id().as_deref() != Some(root_session_id)
            || self.surface != StudioSurface::Chat
        {
            self.open_session_with_focus_policy(root_session_id, true, cx);
        }
        self.reset_drawer(cx);
    }

    /// Shared navigator called identically by original chat questions, background
    /// queue rows, sidebar items, and Progress Board actions.
    pub fn open_attention_target(
        &mut self,
        target: crate::AttentionNavTarget,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::board_projection::AttentionOpenPlan;
        self.close_all_popovers();
        self.close_board_drawer_state(cx);
        self.stale_attention_notice = None;
        match crate::board_projection::plan_attention_open(&self.agent, target)
        {
            AttentionOpenPlan::Missing => {
                self.clear_pending_card_focus();
                self.emit_notice(Some("notice.target_card_unavailable"), cx);
            }
            AttentionOpenPlan::AlreadyResolved {
                root_session_id,
                notice,
            } => {
                let detail_key = notice.detail_key;
                self.focus_root_session_for_attention(&root_session_id, cx);
                self.surface = StudioSurface::Chat;
                self.clear_pending_card_focus();
                self.stale_attention_notice = Some(notice);
                self.emit_notice(Some(detail_key), cx);
            }
            AttentionOpenPlan::ActiveCard {
                root_session_id,
                card_id,
            } => {
                self.focus_root_session_for_attention(&root_session_id, cx);
                self.surface = StudioSurface::Chat;
                self.pending_card_focus = Some(card_id.clone());
                self.pending_card_scroll_target = Some(card_id.clone());
                self.pending_card_focus_target = Some(card_id);
                self.sync_receipts();
            }
            AttentionOpenPlan::ActiveCardless {
                root_session_id,
                event_key,
            } => {
                self.focus_root_session_for_attention(&root_session_id, cx);
                if self.agent.has_messages()
                    || !self
                        .agent
                        .root_pending_cards(&root_session_id)
                        .is_empty()
                    || !self
                        .agent
                        .session_attention_items(&root_session_id)
                        .is_empty()
                {
                    self.surface = StudioSurface::Chat;
                }
                self.clear_pending_card_focus();
                self.expanded_reason_keys.insert(event_key);
                self.sync_receipts();
            }
        }
        cx.notify();
    }

    fn ensure_composer_surface_from_board(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Board {
            return;
        }
        self.close_board_drawer_state(cx);
        self.clear_preview_state(cx);
        let board_sid = self
            .board_state(cx)
            .selected_session_id()
            .filter(|id| *id != crate::ports::UNASSIGNED_QUEUE_SESSION_ID)
            .map(str::to_owned);
        if let Some(sid) = board_sid {
            self.open_session(&sid, cx);
        } else {
            self.surface = StudioSurface::Home;
            self.emit_notice(None, cx);
            cx.emit(super::StudioEvent::SessionsChanged);
            cx.notify();
        }
    }

    pub(crate) fn quote_file_to_composer(
        &mut self,
        path: &str,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        use gpui::Focusable as _;
        self.ensure_composer_surface_from_board(cx);
        let quote_text =
            crate::composer_state::format_drawer_quote_text(path, &self.i18n);
        self.set_active_quote(
            crate::quote::QuoteRole::Assistant,
            &quote_text,
            cx,
        );
        if let Some(window) = window {
            self.prompt.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.pending_composer_focus = true;
        }
    }

    pub(crate) fn request_fix_in_chat(
        &mut self,
        summary: String,
        path: Option<String>,
        window: Option<&mut Window>,
        cx: &mut Context<'_, Self>,
    ) {
        use gpui::Focusable as _;
        self.ensure_composer_surface_from_board(cx);
        let fix_text = crate::composer_state::format_drawer_fix_prompt(
            &summary,
            path.as_deref(),
            &self.i18n,
        );
        if self.prompt_text(cx).trim().is_empty() {
            self.fill_prompt(&fix_text, cx);
        } else {
            self.set_active_quote(
                crate::quote::QuoteRole::Assistant,
                &fix_text,
                cx,
            );
        }
        if let Some(window) = window {
            self.prompt.read(cx).focus_handle(cx).focus(window, cx);
        } else {
            self.pending_composer_focus = true;
        }
    }
}
