//! `StudioPanel` thin view/action coordination bridging pure `RenderOnce` views
//! and `Entity<WorkActionRunner>` back onto `StudioPanel`.

use super::{StudioPanel, StudioSurface};
use flowy_agent::{
    AttentionItem, CancelOutcome, CardActionOutcome, CardSelection,
};
use gpui::{AnyElement, Context, IntoElement, Window, div};
use std::collections::HashMap;
use std::rc::Rc;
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
                        self.refresh_board_snapshot_for_reason(
                            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                            cx,
                        );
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
                        self.refresh_board_snapshot_for_reason(
                            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                            cx,
                        );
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
                        self.refresh_board_snapshot_for_reason(
                            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                            cx,
                        );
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
                        self.refresh_board_snapshot_for_reason(
                            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                            cx,
                        );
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
                        self.refresh_board_snapshot_for_reason(
                            crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                            cx,
                        );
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
                self.refresh_board_snapshot_for_reason(
                    crate::snapshot_coordinator::SnapshotRefreshReason::UserAction,
                    cx,
                );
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

    pub(super) fn handle_pending_card_action(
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
            PendingCardAction::SetExpanded(expanded) => {
                self.set_pending_cards_expanded(expanded, cx);
            }
        }
    }

    pub(crate) fn pending_cards_slot(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let session_id = self.agent.active_session_id()?;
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
            return route_banner;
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
            collapsed: !self.pending_cards_expanded,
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
        let slot = if let Some(banner) = route_banner {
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
        };
        Some(slot)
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

    /// Refreshes the Popover's source snapshot cheaply for progress-only updates.
    ///
    /// If topology or an attention/delivery boundary changed, it falls back to one
    /// authoritative full input collection. It never performs that collection for
    /// ordinary heartbeat/title/status progress while work remains in-flight.
    pub(crate) fn refresh_popover_works(&mut self, cx: &mut Context<'_, Self>) {
        let started = std::time::Instant::now();
        let progress = self.agent.live_session_progress_snapshot();
        let mut next_snapshot = self.read_snapshot.clone();
        let overlay = super::popover_snapshot::apply_live_progress(
            &mut next_snapshot,
            &progress,
        );
        let mut used_full_snapshot = false;

        match overlay {
            super::popover_snapshot::LiveOverlayResult::RequiresFullSnapshot => {
                if self.snapshot_coordinator.recent_authoritative_collect_within(
                    crate::snapshot_coordinator::POPOVER_SHARE_BOARD_COLLECT,
                ) {
                    tracing::debug!(
                        target: "flowy_studio::snapshot",
                        refresh_kind = "full_boundary",
                        reused_board_collect = true,
                        read_snapshot_rev = self.read_snapshot_rev,
                        "popover structural boundary reused recent board collect"
                    );
                } else {
                    self.refresh_board_snapshot_for_reason(
                        crate::snapshot_coordinator::SnapshotRefreshReason::PopoverStructuralBoundary,
                        cx,
                    );
                    tracing::debug!(
                        target: "flowy_studio::snapshot",
                        refresh_kind = "full_boundary",
                        delegated_board_collect = true,
                        read_snapshot_rev = self.read_snapshot_rev,
                        duration_ms = started.elapsed().as_millis(),
                        "refreshed background-work popover snapshot"
                    );
                    return;
                }
                used_full_snapshot = true;
            }
            super::popover_snapshot::LiveOverlayResult::Updated => {
                self.read_snapshot = next_snapshot;
                self.read_snapshot_rev =
                    self.read_snapshot_rev.wrapping_add(1);
            }
            super::popover_snapshot::LiveOverlayResult::Unchanged => {}
        }

        self.refresh_popover_snapshot();

        tracing::debug!(
            target: "flowy_studio::snapshot",
            refresh_kind = if used_full_snapshot {
                "full_boundary"
            } else {
                "live_progress"
            },
            current_works = self.popover_works.current_works.len(),
            other_works = self.popover_works.other_works.len(),
            current_receipts = self.popover_works.current_receipts.len(),
            other_receipts = self.popover_works.other_receipts.len(),
            read_snapshot_rev = self.read_snapshot_rev,
            duration_ms = started.elapsed().as_millis(),
            "refreshed background-work popover snapshot"
        );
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
            full_access_roots: self.read_snapshot.full_access_root_ids(),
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
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.agent.session_role(session_id)
            == flowy_agent::SessionRole::Worker
        {
            let root_id = self.agent.root_session_id(session_id);
            self.cancel_child_work(&root_id, session_id, cx);
            return;
        }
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
        &mut self,
        root_session_id: &str,
        worker_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let caps = crate::work_stage::evaluate_work_capabilities(
            &self.agent,
            root_session_id,
            worker_id,
            &self.visible_receipts,
        );
        if caps.is_needs_verification {
            self.emit_notice(Some("notice.retry_needs_verification"), cx);
            return;
        }
        self.work_stage
            .revisions
            .mark_stopped(root_session_id, worker_id);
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
        self.close_drawer_from_host(cx);
    }

    /// Shared navigator called identically by original chat questions, background
    /// queue rows, sidebar items, and Progress Board actions.
    pub fn open_attention_target(
        &mut self,
        target: crate::AttentionNavTarget,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::board_projection::AttentionOpenPlan;
        let plan = crate::board_projection::plan_attention_open(
            &self.agent,
            target.clone(),
        );
        // Only an explicit, still-live approval target may navigate to its owning chat.
        if self.agent.active_session_id().as_deref()
            != Some(target.root_session_id.as_str())
            && !matches!(&plan, AttentionOpenPlan::ActiveCard { root_session_id, card_id }
                if root_session_id == &target.root_session_id && target.card_id.as_ref() == Some(card_id))
        {
            self.emit_notice(Some("notice.work_cross_root_blocked"), cx);
            return;
        }
        if target.card_id.is_none()
            && let Some(owner) = target.owner_session_id.as_deref()
            && owner != target.root_session_id
        {
            let title = target
                .fallback_title
                .unwrap_or_else(|| self.t("chat.bg_task_fallback"));
            self.open_work_detail(&target.root_session_id, owner, title, cx);
            return;
        }
        self.close_all_popovers();
        self.close_board_drawer_state(cx);
        self.stale_attention_notice = None;
        match plan {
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
                if self.agent.active_session_id().as_deref()
                    != Some(root_session_id.as_str())
                {
                    return;
                }
                self.surface = StudioSurface::Chat;
                self.return_to_router_stage(cx);
                self.clear_pending_card_focus();
                self.stale_attention_notice = Some(notice);
                self.emit_notice(Some(detail_key), cx);
            }
            AttentionOpenPlan::ActiveCard {
                root_session_id,
                card_id,
            } => {
                self.focus_root_session_for_attention(&root_session_id, cx);
                if self.agent.active_session_id().as_deref()
                    != Some(root_session_id.as_str())
                {
                    return;
                }
                self.surface = StudioSurface::Chat;
                self.return_to_router_stage(cx);
                self.pending_cards_expanded = true;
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
                if self.agent.active_session_id().as_deref()
                    != Some(root_session_id.as_str())
                {
                    return;
                }
                self.return_to_router_stage(cx);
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

    pub(crate) fn quote_file_to_composer(
        &mut self,
        path: &str,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::drawer::PreviewBody;
        let preview = &self.drawer.read(cx).preview_state;
        if self.surface == StudioSurface::Chat
            && !self.work_stage.is_active()
            && self.revision_target.is_none()
            && preview.file.as_deref() == Some(path)
            && !matches!(
                preview.body(),
                None | Some(PreviewBody::Notice(_) | PreviewBody::Loading)
            )
            && let Some(id) = preview
                .artifact_id
                .clone()
                .filter(|id| !id.trim().is_empty())
            && let Ok(Some(record)) = self.agent.artifact(&id)
            && record.available
            && !record.corrupt
        {
            let source = &record.manifest.receipt.session_id;
            let root = self.agent.root_session_id(source);
            if self.agent.active_session_id().as_deref() == Some(root.as_str())
                && preview
                    .source_root_session_id
                    .as_ref()
                    .is_none_or(|r| r == &root)
                && preview.source_work_id.as_ref().is_none_or(|w| w == source)
                && (source == &root || self.can_inspect_work(&root, source))
            {
                self.insert_deliverable_reference(
                    id,
                    crate::ports::basename(path),
                    cx,
                );
                return;
            }
        }
        self.emit_notice(Some("library.source.unavailable"), cx);
    }

    // ── Main-Stage Swarm Work View Coordination ─────────────────────────────

    pub(crate) fn set_pending_cards_expanded(
        &mut self,
        expanded: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.pending_cards_expanded != expanded {
            self.pending_cards_expanded = expanded;
            cx.notify();
        }
    }

    #[must_use]
    pub(crate) fn active_work_capabilities(
        &self,
    ) -> crate::work_stage::WorkCapabilities {
        match &self.work_stage.active_view {
            crate::work_stage::ActiveWorkView::Router => {
                crate::work_stage::WorkCapabilities::default()
            }
            #[cfg(test)]
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt { .. } => {
                crate::work_stage::WorkCapabilities::readonly_receipt()
            }
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                ..
            } => crate::work_stage::evaluate_work_capabilities(
                &self.agent,
                root_session_id,
                work_id,
                &self.visible_receipts,
            ),
        }
    }

    /// Draft key override while viewing a Work or read-only receipt so live
    /// composer auto-saves never overwrite the owning Router conversation's draft.
    pub(crate) fn work_stage_draft_key(&self) -> Option<String> {
        match &self.work_stage.active_view {
            crate::work_stage::ActiveWorkView::Router => None,
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                ..
            } => Some(crate::work_stage::work_draft_key(
                root_session_id,
                work_id,
            )),
            #[cfg(test)]
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt { .. } => {
                Some(crate::work_stage::READONLY_RECEIPT_DRAFT_KEY.to_owned())
            }
        }
    }

    /// Draft key owning the currently mounted composer editor (`Router` session
    /// id, scoped `(root, work)` key, or `READONLY_RECEIPT_DRAFT_KEY`).
    pub(crate) fn active_composer_draft_key(&self) -> Option<String> {
        self.work_stage_draft_key()
            .or_else(|| self.agent.active_session_id())
    }

    /// Returns `(root_session_id, work_id)` when the live composer currently
    /// targets a Work revision draft.
    pub(crate) fn active_revision_draft_owner(
        &self,
    ) -> Option<(String, String)> {
        self.revision_target
            .as_ref()
            .map(|t| (t.root_session_id.clone(), t.work_id.clone()))
            .or_else(|| {
                if let crate::work_stage::ActiveWorkView::WorkSession {
                    root_session_id,
                    work_id,
                    ..
                } = &self.work_stage.active_view
                {
                    Some((root_session_id.clone(), work_id.clone()))
                } else {
                    None
                }
            })
    }

    /// Captures the live composer's attachment signature (valid tray or
    /// inline-token attachments plus whether any invalid tray item exists)
    /// using only `ComposerView`'s public surface.
    pub(crate) fn live_composer_attachment_signature(
        &self,
        pending_override: Option<&flowy_ui::InputContent>,
        cx: &gpui::App,
    ) -> crate::work_stage::DraftAttachmentSignature {
        let composer = self.composer.read(cx);
        let has_invalid = composer.has_invalid_attachments();
        let valid = composer
            .compile_submission(pending_override, None, cx)
            .attachments
            .into_iter()
            .map(|a| (a.path, a.byte_len, a.mime, a.staged))
            .collect();
        crate::work_stage::DraftAttachmentSignature { has_invalid, valid }
    }

    /// Synchronizes the live untrimmed editor text and attachment signature
    /// into the revision ledger's draft state. Returns `true` when the draft
    /// actually changed.
    pub(crate) fn sync_active_revision_draft(
        &mut self,
        cx: &Context<'_, Self>,
    ) -> bool {
        let Some((root_id, work_id)) = self.active_revision_draft_owner()
        else {
            return false;
        };
        let pending_override = self.pending_prompt_content();
        let next = pending_override.as_ref().map_or_else(
            || self.prompt.read(cx).value().to_string(),
            |pending| pending.text().to_string(),
        );
        let next_attachments = self
            .live_composer_attachment_signature(pending_override.as_ref(), cx);
        self.work_stage.revisions.note_draft_edited(
            &root_id,
            &work_id,
            &next,
            &next_attachments,
        )
    }

    /// Drains queued attachment inputs (`LocalFiles` and `StagedAttachment`)
    /// into the active composer's tray (or `pending_override` for workspace
    /// `@file` chips) without requiring a `Window`, so an immediate view switch
    /// in the same GPUI update persists them under the outgoing view's draft
    /// instead of discarding or leaking them.
    fn materialize_pending_attachments_for_stash(
        &mut self,
        pending_override: &mut Option<flowy_ui::InputContent>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.has_queued_attachment_inputs() {
            return false;
        }
        let workspace_root = if self.surface == StudioSurface::Home {
            self.draft_workspace.clone()
        } else {
            self.agent
                .active_bound_workspace()
                .or_else(|| self.draft_workspace.clone())
        };
        let queued = std::mem::take(&mut self.pending_composer_inputs);
        let mut kept = Vec::new();
        let mut tray_changed = false;
        let mut content_changed = false;
        for input in queued {
            match input {
                super::PendingComposerInput::StagedAttachment(att) => {
                    let added = self.composer.update(cx, |composer, _| {
                        composer.stage_attachment_for_tray(att)
                    });
                    tray_changed |= added;
                }
                super::PendingComposerInput::LocalFiles(paths) => {
                    let (added, updated) =
                        self.composer.update(cx, |composer, cx| {
                            composer.stage_local_files_for_stash(
                                &paths,
                                workspace_root.as_deref(),
                                pending_override.as_ref(),
                                cx,
                            )
                        });
                    tray_changed |= added;
                    if let Some(next) = updated {
                        *pending_override = Some(next);
                        content_changed = true;
                    }
                }
                other @ super::PendingComposerInput::DeliverableRef {
                    ..
                } => kept.push(other),
            }
        }
        self.pending_composer_inputs = kept;
        if content_changed && let Some(next) = pending_override.clone() {
            self.set_prompt_content(next, cx);
        }
        if tray_changed {
            self.composer.update(cx, |_, cx| cx.notify());
        }
        tray_changed || content_changed
    }

    /// Saves the currently mounted composer draft strictly under its owning
    /// view key after materializing any queued attachment inputs into the
    /// outgoing composer draft/tray (leaving active view selection intact if a
    /// subsequent navigation fails).
    pub(crate) fn stash_active_view_draft(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        match self.work_stage.active_view.clone() {
            #[cfg(test)]
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt { .. } => {}
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                ..
            } => {
                let key = crate::work_stage::work_draft_key(
                    &root_session_id,
                    &work_id,
                );
                let mut pending_override = self.pending_prompt_content();
                let _ = self.materialize_pending_attachments_for_stash(
                    &mut pending_override,
                    cx,
                );
                let raw = pending_override.as_ref().map_or_else(
                    || self.prompt_text(cx),
                    |content| content.text().to_string(),
                );
                let attachments = self.live_composer_attachment_signature(
                    pending_override.as_ref(),
                    cx,
                );
                let _ = self.work_stage.revisions.note_draft_edited(
                    &root_session_id,
                    &work_id,
                    &raw,
                    &attachments,
                );
                self.composer.update(cx, |composer, cx| {
                    composer.stash_current_draft(
                        &key,
                        pending_override.as_ref(),
                        None,
                        cx,
                    );
                    composer.sync_draft_context(
                        crate::composer::ComposerSurfaceMode::ActiveChat,
                        Some(&key),
                    );
                });
            }
            crate::work_stage::ActiveWorkView::Router => {
                let Some(current) = self.agent.active_session_id() else {
                    // Keep an empty Home Fresh Desk from overwriting an
                    // existing `__home__` recovery draft, while preserving any
                    // valid attachment queued in the same update before render.
                    if self.has_queued_attachment_inputs() {
                        let mut pending_override =
                            self.pending_prompt_content();
                        if self.materialize_pending_attachments_for_stash(
                            &mut pending_override,
                            cx,
                        ) {
                            let quote = self.active_quote.clone();
                            self.composer.update(cx, |composer, cx| {
                                composer.stash_home_draft(
                                    pending_override.as_ref(),
                                    quote,
                                    cx,
                                );
                                composer.sync_draft_context(
                                    crate::composer::ComposerSurfaceMode::HomeDraft,
                                    None,
                                );
                            });
                        }
                    }
                    return;
                };
                let mut pending_override = self.pending_prompt_content();
                let _ = self.materialize_pending_attachments_for_stash(
                    &mut pending_override,
                    cx,
                );
                let draft = pending_override.as_ref().map_or_else(
                    || self.prompt_text(cx),
                    |content| content.text().to_string(),
                );
                self.drafts.insert(current.clone(), draft);
                let quote = self.active_quote.clone();
                if let Some(q) = &quote {
                    self.draft_quotes.insert(current.clone(), q.clone());
                } else {
                    self.draft_quotes.remove(&current);
                }
                self.composer.update(cx, |composer, cx| {
                    composer.stash_current_draft(
                        &current,
                        pending_override.as_ref(),
                        quote,
                        cx,
                    );
                    composer.sync_draft_context(
                        crate::composer::ComposerSurfaceMode::ActiveChat,
                        Some(&current),
                    );
                });
            }
        }
    }

    fn install_restored_draft_content(
        &mut self,
        content: flowy_ui::InputContent,
        cx: &mut Context<'_, Self>,
    ) {
        if content.tokens().is_empty() {
            self.set_prompt_text(content.text().to_string(), cx);
        } else {
            self.set_prompt_content(content, cx);
        }
    }

    /// Restores a Router conversation's persisted text, inline tokens,
    /// attachments, and quote into the composer without leaking another view's
    /// transient tray state.
    pub(crate) fn restore_router_draft_for(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        self.clear_pending_composer_inputs();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
        });
        let restored = self.composer.update(cx, |composer, _| {
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::ActiveChat,
                Some(session_id),
            );
            composer.restore_chat_draft(session_id)
        });
        self.quote_session = Some(session_id.to_owned());
        self.active_quote = self.draft_quotes.remove(session_id);
        if let Some((content, persisted_quote)) = restored {
            self.install_restored_draft_content(content, cx);
            if self.active_quote.is_none()
                && let Some(quote) = persisted_quote
            {
                self.active_quote = Some(quote);
            }
        } else {
            let draft =
                self.drafts.get(session_id).cloned().unwrap_or_default();
            self.set_prompt_text(draft, cx);
        }
    }

    fn restore_work_draft_for(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let key = crate::work_stage::work_draft_key(root_session_id, work_id);
        self.active_quote = None;
        self.quote_session = None;
        self.clear_pending_composer_inputs();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
        });
        let restored = self.composer.update(cx, |composer, _| {
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::ActiveChat,
                Some(&key),
            );
            composer.restore_chat_draft(&key)
        });
        if let Some((content, _)) = restored {
            let raw = content.text().to_string();
            let attachments =
                self.live_composer_attachment_signature(Some(&content), cx);
            self.work_stage.revisions.hydrate_draft_if_absent(
                root_session_id,
                work_id,
                &raw,
                &attachments,
            );
            self.install_restored_draft_content(content, cx);
        } else {
            let raw = self
                .work_stage
                .revisions
                .draft_raw_text(root_session_id, work_id)
                .unwrap_or_default()
                .to_owned();
            self.set_prompt_text(raw, cx);
        }
    }

    fn can_inspect_work(&self, root: &str, work: &str) -> bool {
        self.agent.active_session_id().as_deref() == Some(root)
            && self.agent.root_session_id(work) == root
            && self
                .agent
                .child_works(root)
                .iter()
                .any(|w| w.work_id == work)
    }

    #[must_use]
    pub fn inspected_session_id<'a>(
        &self,
        cx: &'a gpui::App,
    ) -> Option<&'a str> {
        let drawer = self.drawer.read(cx);
        if drawer.is_open()
            && let Some(crate::drawer::InspectedWork::Session { id, .. }) =
                drawer.inspected_work.as_ref()
        {
            Some(id)
        } else {
            None
        }
    }

    pub fn open_work_detail(
        &mut self,
        root: &str,
        work: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.can_inspect_work(root, work) {
            self.emit_notice(Some("notice.work_cross_root_blocked"), cx);
            return false;
        }
        self.open_work_inspector(
            crate::drawer::InspectedWork::Session {
                id: work.to_owned(),
                title,
            },
            cx,
        );
        true
    }

    pub fn open_work_in_main_stage(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        title: String,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let owns_work = self.agent.root_session_id(work_id) == root_session_id
            && self
                .agent
                .child_works(root_session_id)
                .iter()
                .any(|w| w.work_id == work_id);
        if !owns_work {
            self.drawer.update(cx, |drawer, _| {
                drawer.clear_pending_keep_preview();
            });
            self.emit_notice(Some("notice.work_cross_root_blocked"), cx);
            return false;
        }
        self.close_all_popovers();
        if self.agent.active_session_id().as_deref() != Some(root_session_id)
            || self.surface != StudioSurface::Chat
        {
            self.open_session(root_session_id, cx);
            if self.agent.active_session_id().as_deref()
                != Some(root_session_id)
            {
                self.drawer.update(cx, |drawer, _| {
                    drawer.clear_pending_keep_preview();
                });
                if self.notice.is_none() {
                    self.emit_notice(Some("notice.session_storage_failed"), cx);
                }
                return false;
            }
        }
        let same_work = matches!(
            &self.work_stage.active_view,
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id: r,
                work_id: w,
                ..
            } if r == root_session_id && w == work_id
        );
        if !same_work {
            self.stash_active_view_draft(cx);
            self.work_stage.expanded_substeps.clear();
            self.work_stage.clear_message_focus();
            self.work_stage
                .scroll
                .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
            let keep_target = self.revision_target.as_ref().is_some_and(|t| {
                t.root_session_id == root_session_id && t.work_id == work_id
            });
            if !keep_target {
                self.revision_target = None;
            }
            let key =
                crate::work_stage::work_draft_key(root_session_id, work_id);
            self.composer.update(cx, |composer, _| {
                composer.sync_draft_context(
                    crate::composer::ComposerSurfaceMode::ActiveChat,
                    Some(&key),
                );
            });
            self.restore_work_draft_for(root_session_id, work_id, cx);
        }
        self.arm_revision(root_session_id, work_id, &title);
        self.work_stage.active_view =
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id: root_session_id.to_owned(),
                work_id: work_id.to_owned(),
                title,
            };
        if self.surface != StudioSurface::Chat {
            self.surface = StudioSurface::Chat;
        }
        self.dialogue_memory.update(
            cx,
            crate::dialogue_memory::DialogueMemoryController::clear_pending_selections,
        );
        self.sync_dialogue_memory_popovers(cx);
        self.sync_drawer_for_active_work_stage(cx);
        cx.notify();
        true
    }

    #[cfg(test)]
    pub(crate) fn open_receipt_in_main_stage(
        &mut self,
        receipt: flowy_agent::AcceptedMessage,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_all_popovers();
        self.stash_active_view_draft(cx);
        self.revision_target = None;
        self.active_quote = None;
        self.quote_session = None;
        self.clear_pending_composer_inputs();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
        });
        self.composer.update(cx, |composer, _| {
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::ActiveChat,
                Some(crate::work_stage::READONLY_RECEIPT_DRAFT_KEY),
            );
        });
        self.set_prompt_text("", cx);
        let root_session_id = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
            .map(|sid| self.agent.root_session_id(sid));
        self.work_stage.expanded_substeps.clear();
        self.work_stage.clear_message_focus();
        self.work_stage
            .scroll
            .set_offset(gpui::point(gpui::px(0.), gpui::px(0.)));
        self.work_stage.active_view =
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt {
                root_session_id,
                receipt: Box::new(receipt),
            };
        if self.surface != StudioSurface::Chat {
            self.surface = StudioSurface::Chat;
        }
        self.dialogue_memory.update(
            cx,
            crate::dialogue_memory::DialogueMemoryController::clear_pending_selections,
        );
        self.sync_dialogue_memory_popovers(cx);
        self.sync_drawer_for_active_work_stage(cx);
        cx.notify();
    }

    pub fn return_to_router_stage(&mut self, cx: &mut Context<'_, Self>) {
        if self.work_stage.active_view.is_router() {
            return;
        }
        self.stash_active_view_draft(cx);
        self.work_stage.active_view = crate::work_stage::ActiveWorkView::Router;
        self.work_stage.expanded_substeps.clear();
        self.work_stage.clear_message_focus();
        self.revision_target = None;
        self.clear_pending_composer_inputs();
        if let Some(active_root) = self.agent.active_session_id() {
            let mode = if self.surface == StudioSurface::Chat {
                crate::composer::ComposerSurfaceMode::ActiveChat
            } else {
                crate::composer::ComposerSurfaceMode::HomeDraft
            };
            self.composer.update(cx, |composer, _| {
                composer.sync_draft_context(mode, Some(&active_root));
            });
            self.restore_router_draft_for(&active_root, cx);
        } else {
            self.surface = self.empty_chat_surface();
            self.composer.update(cx, |composer, _| {
                composer.clear_transient_state();
            });
            self.composer.update(cx, |composer, _| {
                composer.sync_draft_context(
                    crate::composer::ComposerSurfaceMode::HomeDraft,
                    None,
                );
            });
            self.active_quote = None;
            self.quote_session = None;
            self.set_prompt_text("", cx);
        }
        self.sync_dialogue_memory_context(false, cx);
        self.sync_dialogue_memory_popovers(cx);
        self.sync_drawer_for_active_work_stage(cx);
        cx.notify();
    }

    /// Stashes any active Work view draft and resets the composer back to a
    /// clean unbound `HomeDraft` before a workspace-rebind transition moves to
    /// `StudioSurface::Home`. Leaves plain `Router` drafts untouched.
    pub(super) fn exit_work_stage_for_home(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if !self.work_stage.is_active() {
            return false;
        }
        self.stash_active_view_draft(cx);
        self.work_stage.reset_to_router();
        self.revision_target = None;
        self.active_quote = None;
        self.quote_session = None;
        self.clear_pending_composer_inputs();
        self.composer.update(cx, |composer, _| {
            composer.clear_transient_state();
            composer.sync_draft_context(
                crate::composer::ComposerSurfaceMode::HomeDraft,
                None,
            );
        });
        self.set_prompt_text("", cx);
        self.sync_drawer_for_active_work_stage(cx);
        true
    }

    #[must_use]
    pub const fn is_work_stage_active(&self) -> bool {
        self.work_stage.is_active()
    }

    #[must_use]
    #[cfg(test)]
    pub const fn is_read_only_receipt_active(&self) -> bool {
        matches!(
            self.work_stage.active_view,
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt { .. }
        )
    }

    #[must_use]
    pub const fn active_work_stage_ids(&self) -> Option<(&str, &str)> {
        if let crate::work_stage::ActiveWorkView::WorkSession {
            root_session_id,
            work_id,
            ..
        } = &self.work_stage.active_view
        {
            Some((root_session_id.as_str(), work_id.as_str()))
        } else {
            None
        }
    }

    #[must_use]
    pub fn work_stage_scroll_offset(&self) -> gpui::Point<gpui::Pixels> {
        self.work_stage.scroll.offset()
    }

    pub(crate) fn apply_pending_work_stage_scroll(
        &mut self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) {
        if self.surface != StudioSurface::Chat || !self.work_stage.is_active() {
            return;
        }
        let Some(focus) = self.work_stage.pending_scroll_focus.clone() else {
            return;
        };
        let matches_active = matches!(
            &self.work_stage.active_view,
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                ..
            } if root_session_id == &focus.root_session_id
                && work_id == &focus.work_id
        );
        if !matches_active {
            self.work_stage.pending_scroll_focus = None;
            self.work_stage.pending_scroll_retries = 0;
            return;
        }
        if let Some((epoch, child_idx)) =
            self.work_stage.rendered_focus_child.get()
            && epoch == focus.epoch
        {
            let vp = self.work_stage.scroll.bounds();
            if vp.size.height > gpui::px(0.)
                && let Some(item_bounds) =
                    self.work_stage.scroll.bounds_for_item(child_idx)
            {
                let current = self.work_stage.scroll.offset();
                let max_y =
                    self.work_stage.scroll.max_offset().y.max(gpui::px(0.));
                let desired_top = vp.origin.y
                    + (vp.size.height - item_bounds.size.height)
                        .max(gpui::px(0.))
                        * 0.35;
                let next_y = (desired_top - item_bounds.origin.y)
                    .clamp(-max_y, gpui::px(0.));
                self.work_stage
                    .scroll
                    .set_offset(gpui::point(current.x, next_y));
                self.work_stage.pending_scroll_focus = None;
                self.work_stage.pending_scroll_retries = 0;
                let weak = cx.weak_entity();
                window.on_next_frame(move |_, cx| {
                    let _ = weak.update(cx, |_, cx| cx.notify());
                });
                return;
            }
            self.work_stage.scroll.scroll_to_item(child_idx);
        }
        if self.work_stage.pending_scroll_retries < 8 {
            self.work_stage.pending_scroll_retries += 1;
            let weak = cx.weak_entity();
            window.on_next_frame(move |_, cx| {
                let _ = weak.update(cx, |_, cx| cx.notify());
            });
        } else {
            self.work_stage.pending_scroll_focus = None;
            self.work_stage.pending_scroll_retries = 0;
        }
    }

    pub fn open_workbench_drawer(&mut self, cx: &mut Context<'_, Self>) {
        if !self.drawer.read(cx).is_open() {
            self.toggle_deliverables(cx);
        }
    }

    /// Pushes already-cached `StudioReadSnapshot` metadata into the right-hand
    /// drawer so Hub render frames avoid locking `AgentHandle` (`R09`).
    pub(crate) fn sync_drawer_read_context_quiet(
        &self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.last_synced_drawer_snapshot_rev.get() == self.read_snapshot_rev
        {
            self.drawer.update(
                cx,
                crate::drawer::WorkbenchDrawer::reconcile_team_context,
            );
            return;
        }
        self.last_synced_drawer_snapshot_rev
            .set(self.read_snapshot_rev);
        if self.read_snapshot.sessions.is_empty()
            && self.read_snapshot.active_session_id.is_none()
        {
            self.drawer.update(cx, |drawer, cx| {
                drawer.sync_read_context_quiet(None, None, Arc::from([]));
                drawer.sync_task_board(None);
                drawer.sync_team_root(None, cx);
            });
            return;
        }
        let active_session_id = self.read_snapshot.active_session_id.clone();
        let active_entry = active_session_id.as_deref().and_then(|sid| {
            let root_id = self.read_snapshot.root_session_id(sid);
            self.read_snapshot
                .sessions
                .iter()
                .find(|session| session.summary.id == root_id)
        });
        let workspace_root = active_entry
            .and_then(|session| session.summary.workspace_root.as_ref())
            .map(|path| {
                crate::ports::display_path_str(&path.to_string_lossy())
            });
        let child_works: Arc<[flowy_agent::ChildWorkSummary]> = active_entry
            .filter(|session| session.role == flowy_agent::SessionRole::Router)
            .map_or_else(
                || Arc::from([]),
                |session| Arc::from(session.child_works.as_slice()),
            );
        let team_root = active_entry
            .filter(|session| {
                self.read_snapshot.engine_ready
                    && session.role == flowy_agent::SessionRole::Router
                    && !session.summary.archived
                    && Some(&session.summary.id) == active_session_id.as_ref()
            })
            .map(|session| session.summary.id.clone());
        self.drawer.update(cx, |drawer, cx| {
            drawer.sync_read_context_quiet(
                active_session_id,
                workspace_root,
                child_works,
            );
            drawer.sync_task_board(self.read_snapshot.task_board.clone());
            drawer.sync_team_root(team_root, cx);
        });
    }

    fn build_active_drawer_scope(&self) -> crate::drawer::DrawerScope {
        match &self.work_stage.active_view {
            crate::work_stage::ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                title,
            } => {
                let snapshot_work = self
                    .read_snapshot
                    .sessions
                    .iter()
                    .find(|session| session.summary.id == *root_session_id)
                    .and_then(|session| {
                        session
                            .child_works
                            .iter()
                            .find(|work| work.work_id == *work_id)
                    })
                    .cloned();
                let summary = snapshot_work.or_else(|| {
                    self.agent
                        .child_works(root_session_id)
                        .into_iter()
                        .find(|work| work.work_id == *work_id)
                });
                let delivered_artifact_ids = summary.as_ref().map_or_else(
                    std::collections::HashSet::new,
                    |work| {
                        work.delivered_artifact_ids.iter().cloned().collect()
                    },
                );
                let work_lines = self.agent.session_lines(work_id);
                let workspace_files =
                    crate::feed::ChatFeed::collect_all_deliverable_items(
                        &work_lines,
                    );
                let mut authorized_artifact_ids =
                    std::collections::HashSet::new();
                for line in &work_lines {
                    match line {
                        flowy_agent::ChatLine::Artifact { artifact_id }
                            if !delivered_artifact_ids
                                .contains(artifact_id) =>
                        {
                            authorized_artifact_ids.insert(artifact_id.clone());
                        }
                        flowy_agent::ChatLine::User {
                            submission: Some(submission),
                            ..
                        } => {
                            for reference in &submission.references {
                                if let flowy_agent::ContextReference::DeliverableArtifact {
                                    artifact_id,
                                    ..
                                } = reference
                                    && !delivered_artifact_ids
                                        .contains(artifact_id)
                                {
                                    authorized_artifact_ids
                                        .insert(artifact_id.clone());
                                }
                            }
                        }
                        _ => {}
                    }
                }
                crate::drawer::DrawerScope::Work(Box::new(
                    crate::drawer::WorkDrawerScope {
                        root_session_id: root_session_id.clone(),
                        work_id: work_id.clone(),
                        title: title.clone(),
                        delivered_artifact_ids,
                        authorized_artifact_ids,
                        workspace_files,
                    },
                ))
            }
            crate::work_stage::ActiveWorkView::Router => {
                crate::drawer::DrawerScope::Router
            }
            #[cfg(test)]
            crate::work_stage::ActiveWorkView::ReadOnlyReceipt { .. } => {
                crate::drawer::DrawerScope::Router
            }
        }
    }

    pub(crate) fn sync_drawer_for_active_work_stage(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.sync_drawer_read_context_quiet(cx);
        let scope = self.build_active_drawer_scope();
        let workspace_w = self.workspace_width_px;
        let close_popovers = self.drawer.update(cx, |drawer, cx| {
            drawer.on_work_scope_changed(scope, workspace_w, cx)
        });
        if close_popovers {
            self.close_all_popovers();
        }
    }

    fn task_drawer_versions(&self) -> (u64, u64) {
        (
            self.agent.context_generation(),
            self.agent.router_task_revision(),
        )
    }

    /// Returns deduplicated `(running_count, waiting_count, active_total)` for
    /// the floating A2 task drawer badge purely from the cached read snapshot.
    #[must_use]
    pub fn task_drawer_badge_counts(&self) -> (usize, usize, usize) {
        self.task_drawer_cache.badge_counts(
            self.read_snapshot_rev,
            &self.read_snapshot,
            self.task_drawer_versions(),
        )
    }

    #[must_use]
    pub fn fits_task_rail(width: f32) -> bool {
        width.is_finite()
            && width
                >= crate::router_works::TaskDrawerView::RAIL_WIDTH
                    + crate::drawer::shell_view::DRAWER_OVERLAY_THRESHOLD_W
    }

    /// Keep a stable spring across toggles. Drop the interactive subtree as
    /// soon as the rail closes, so hidden rows cannot receive input.
    #[must_use]
    pub fn task_rail_slot(
        &self,
        content: Option<AnyElement>,
        cx: &gpui::App,
    ) -> AnyElement {
        use gpui::{AnimationExt, SpringAnimation, div, prelude::*, px};
        let width = if content.is_some() {
            crate::router_works::TaskDrawerView::RAIL_WIDTH
        } else {
            0.
        };
        let slot = div()
            .flex_none()
            .h_full()
            .overflow_hidden()
            .bg(self.theme.card())
            .children(content);
        let policy = crate::drawer::shell_view::effective_motion_policy(
            self.theme.motion_policy(),
            cx,
        );
        if crate::motion::travel_scale(policy) == 0. {
            return slot.w(px(width)).into_any_element();
        }
        slot.with_spring(
            "task-rail-width",
            SpringAnimation::new(crate::motion::spring_crit())
                .to(width)
                .with_epsilon(0.5),
            |el, w| el.w(px(w.max(0.))),
        )
        .into_any_element()
    }

    /// Renders the pinned or floating task drawer (clamped to
    /// shell content width, bounded paging in "All tasks" mode) purely from the
    /// cached read snapshot with zero `AgentHandle` lock scans.
    ///
    /// `on_close` receives `true` when closing after navigating to a Work or
    /// the main Router so the host switches back to `Section::Studio`, and
    /// `false` on plain dismissal.
    #[must_use]
    pub fn render_task_drawer(
        &self,
        pinned: bool,
        (show_all, page_limit): (bool, usize),
        on_toggle_all: crate::UiWindowCallback,
        on_load_more: crate::UiWindowCallback,
        on_close: crate::TaskDrawerCloseCallback,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let viewport_w = if self.shell_content_size_px.0 > 0.0 {
            self.shell_content_size_px.0
        } else {
            self.workspace_width_px
        };
        let viewport_h = if self.shell_content_size_px.1 > 0.0 {
            self.shell_content_size_px.1
        } else {
            self.workspace_height_px
        };
        let active_work_id = self.active_work_stage_ids().map(|(_, wid)| wid);
        let height_tier =
            crate::router_works::TaskDrawerHeightTier::from_viewport_height(
                viewport_h,
            );
        let versions = self.task_drawer_versions();
        let projection = self.task_drawer_cache.projection(
            self.read_snapshot_rev,
            &self.read_snapshot,
            versions,
            active_work_id,
            height_tier,
            &self.i18n,
        );
        let max_height_px = if viewport_h > 0.0 {
            (viewport_h - 180.0).max(180.0)
        } else {
            420.0
        };
        let effective_page_limit = if page_limit == 0 {
            crate::router_works::TASK_DRAWER_DEFAULT_PAGE_SIZE
        } else {
            page_limit
        };
        let weak = cx.entity().downgrade();
        let on_action: crate::router_works::TaskDrawerActionHandler =
            Rc::new(move |action, window, cx| {
                use crate::router_works::TaskDrawerAction as A;
                if matches!(&action, A::OpenTask(_) | A::OpenWorkDetail { .. })
                    && !weak.upgrade().is_some_and(|entity| {
                        let panel = entity.read(cx);
                        panel.task_drawer_versions() == versions
                            && panel
                                .task_drawer_cache
                                .validate(&panel.read_snapshot, versions)
                    })
                {
                    if !pinned {
                        on_close(false, window, cx);
                    }
                    return;
                }
                match action {
                    A::OpenTask(target) => {
                        let opened = weak
                            .update(cx, |panel, cx| {
                                panel.sync_drawer_read_context_quiet(cx);
                                if !panel
                                    .drawer
                                    .read(cx)
                                    .task_board()
                                    .is_some_and(|board| {
                                        panel.agent.active_session_id().as_ref()
                                            == Some(&board.root_session_id)
                                            && target.resolve(board).is_some()
                                    })
                                {
                                    panel.emit_notice(
                                        Some("notice.work_cross_root_blocked"),
                                        cx,
                                    );
                                    return false;
                                }
                                panel.drawer.update(cx, |drawer, cx| {
                                    drawer.focus_team_target(target, cx);
                                });
                                panel.close_all_popovers();
                                cx.notify();
                                true
                            })
                            .unwrap_or(false);
                        if opened || !pinned {
                            on_close(opened, window, cx);
                        }
                    }
                    A::OpenWorkDetail {
                        root_session_id,
                        work_id,
                        title,
                    } => {
                        let opened = weak
                            .update(cx, |panel, cx| {
                                panel.open_work_detail(
                                    &root_session_id,
                                    &work_id,
                                    title,
                                    cx,
                                )
                            })
                            .unwrap_or(false);
                        if opened || !pinned {
                            on_close(opened, window, cx);
                        }
                    }
                    A::ToggleShowAll => on_toggle_all(window, cx),
                    A::LoadMore => on_load_more(window, cx),
                    A::Close => on_close(false, window, cx),
                }
            });
        crate::router_works::TaskDrawerView {
            pinned,
            projection,
            show_all,
            page_limit: effective_page_limit,
            viewport_width_px: viewport_w,
            max_height_px,
            labels: crate::router_works::TaskDrawerLabels::from_i18n(
                &self.i18n,
            ),
            i18n: self.i18n.clone(),
            full_access_roots: self.read_snapshot.full_access_root_ids(),
            on_action,
        }
        .into_any_element()
    }

    /// Registers the host callback invoked by the Router-scope "Go to library"
    /// row inside the right-hand workbench drawer.
    pub fn set_drawer_open_library_handler(
        &self,
        handler: Option<crate::UiWindowCallback>,
        cx: &mut Context<'_, Self>,
    ) {
        self.drawer.update(cx, |drawer, _| {
            drawer.set_on_open_library(handler);
        });
    }

    /// Preview an authorized local Worker file without changing the input
    /// target. Fall back to the committed payload if the source isn't ready.
    pub(super) fn try_open_drawer_artifact_preview(
        &self,
        artifact_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Ok(Some(record)) = self.agent.artifact(artifact_id) else {
            return false;
        };
        if !record.available || record.corrupt {
            return false;
        }
        let rel = record.manifest.source_relative_path.trim();
        if rel.is_empty()
            || !std::path::Path::new(rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return false;
        }
        let source_sid = record.manifest.receipt.session_id.as_str();
        if self.agent.session_role(source_sid)
            != flowy_agent::SessionRole::Worker
        {
            return false;
        }
        let root_id = self.agent.root_session_id(source_sid);
        let work = self
            .read_snapshot
            .sessions
            .iter()
            .find(|s| s.summary.id == root_id)
            .and_then(|s| {
                s.child_works.iter().find(|w| w.work_id == source_sid)
            })
            .cloned()
            .or_else(|| {
                self.agent
                    .child_works(&root_id)
                    .into_iter()
                    .find(|w| w.work_id == source_sid)
            });
        let Some(work) = work else {
            return false;
        };
        let Some(workspace_root) = work.workspace_root.as_ref() else {
            return false;
        };
        let candidate = workspace_root.join(rel);
        let Some(resolved) =
            crate::ports::resolve_safe_local_file(&candidate.to_string_lossy())
        else {
            return false;
        };
        let root_key =
            crate::ports::canonical_path_key(&workspace_root.to_string_lossy());
        let file_key =
            crate::ports::canonical_path_key(&resolved.to_string_lossy());
        if root_key.is_empty()
            || file_key.is_empty()
            || !std::path::Path::new(&file_key)
                .starts_with(std::path::Path::new(&root_key))
        {
            return false;
        }
        self.open_drawer_work_file_preview(
            resolved.to_string_lossy().into_owned(),
            Some(artifact_id.to_owned()),
            Some(root_id),
            Some(work.work_id),
            Some(work.title),
            cx,
        )
    }

    pub fn open_drawer_work_file_preview(
        &self,
        path: String,
        artifact_id: Option<String>,
        source_root_session_id: Option<String>,
        source_work_id: Option<String>,
        source_work_title: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.sync_drawer_host_quiet(cx);
        let source = crate::drawer::PreviewSourceMeta {
            artifact_id,
            source_root_session_id,
            source_work_id,
            source_work_title,
        };
        let opened = self.drawer.update(cx, |drawer, cx| {
            if source.artifact_id.is_some()
                && !drawer.recent_source_available(&path, &source, cx)
            {
                return false;
            }
            drawer.open_drawer_file_preview_with_source(path, source, cx);
            true
        });
        if opened {
            cx.notify();
        }
        opened
    }

    pub fn dismiss_top_studio_layer(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.is_composer_completion_open(cx) {
            return false;
        }
        if self.popover != super::ActivePopover::None {
            self.close_all_popovers();
            cx.notify();
            return true;
        }
        if self.drawer.read(cx).is_open() {
            if self.drawer.read(cx).drawer_expanded {
                self.drawer.update(
                    cx,
                    crate::drawer::WorkbenchDrawer::toggle_drawer_expanded,
                );
            } else {
                self.close_drawer_from_host(cx);
            }
            cx.notify();
            return true;
        }
        if self.work_stage.is_active() {
            self.return_to_router_stage(cx);
            return true;
        }
        false
    }

    fn work_stage_action_handler(
        cx: &Context<'_, Self>,
    ) -> crate::work_stage::WorkStageActionHandler {
        let weak = cx.entity().downgrade();
        Arc::new(move |action, _window, cx| {
            let _ = weak.update(cx, |panel, cx| {
                panel.handle_work_stage_action(action, cx);
            });
        })
    }

    pub(crate) fn work_member_bar_element(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        crate::work_stage::build_member_bar_element_with_siblings(
            &self.agent,
            &self.work_stage,
            !self.host_owns_shell_top_bar,
            &self.i18n,
            Self::work_stage_action_handler(cx),
        )
    }

    pub(crate) fn work_stage_body_element(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        crate::work_stage::build_stage_canvas_element(
            &self.agent,
            &self.work_stage,
            &self.visible_receipts,
            &self.board_work_progress,
            &self.i18n,
            Self::work_stage_action_handler(cx),
        )
    }

    pub(crate) fn handle_work_stage_action(
        &mut self,
        action: crate::work_stage::WorkStageAction,
        cx: &mut Context<'_, Self>,
    ) {
        use crate::work_stage::WorkStageAction as A;
        match action {
            A::ReturnToRouter => self.return_to_router_stage(cx),
            A::SelectWork {
                root_session_id,
                work_id,
                title,
            } => {
                let _ = self.open_work_detail(
                    &root_session_id,
                    &work_id,
                    title,
                    cx,
                );
            }
            A::ToggleSubstep(key) => {
                self.work_stage.toggle_substep(key);
                cx.notify();
            }
            A::BeginRevision {
                root_session_id,
                work_id,
                title,
            } => {
                let caps = crate::work_stage::evaluate_work_capabilities(
                    &self.agent,
                    &root_session_id,
                    &work_id,
                    &self.visible_receipts,
                );
                if !caps.can_revise {
                    self.emit_notice(
                        Some(
                            caps.blocked_reason
                                .unwrap_or("notice.work_action_blocked"),
                        ),
                        cx,
                    );
                    return;
                }
                self.begin_work_revision(&root_session_id, &work_id, title, cx);
            }
            A::StopWork {
                root_session_id,
                work_id,
            } => {
                let caps = crate::work_stage::evaluate_work_capabilities(
                    &self.agent,
                    &root_session_id,
                    &work_id,
                    &self.visible_receipts,
                );
                if !caps.can_stop {
                    self.emit_notice(
                        Some(
                            caps.blocked_reason
                                .unwrap_or("notice.work_action_blocked"),
                        ),
                        cx,
                    );
                    return;
                }
                self.cancel_child_work(&root_session_id, &work_id, cx);
            }
            A::OpenTrace(session_id) => {
                self.open_session_trace_modal(session_id, cx);
            }
            A::OpenAttentionTarget(target) => {
                self.open_attention_target(target, cx);
            }
            A::RetryDeadReceipt(receipt_id) => {
                self.retry_dead_receipt(&receipt_id, cx);
            }
            A::RetryDelivery {
                session_id,
                submission_id,
            } => {
                self.retry_delivery_for_session(&session_id, submission_id, cx);
            }
            A::RetryRevision {
                root_session_id,
                work_id,
                req_id,
                edit_rev,
            } => {
                let on_owner_work = matches!(
                    &self.work_stage.active_view,
                    crate::work_stage::ActiveWorkView::WorkSession {
                        root_session_id: r,
                        work_id: w,
                        ..
                    } if r == &root_session_id && w == &work_id
                );
                if !on_owner_work {
                    return;
                }
                let current_raw = self.prompt_text(cx);
                let pending_override = self.pending_prompt_content();
                let current_attachments = self
                    .live_composer_attachment_signature(
                        pending_override.as_ref(),
                        cx,
                    );
                let _ = self.work_stage.revisions.note_draft_edited(
                    &root_session_id,
                    &work_id,
                    &current_raw,
                    &current_attachments,
                );
                if let Some(notice) = self.revision_attachment_block_notice(cx)
                {
                    self.emit_notice(Some(notice), cx);
                    return;
                }
                let Some((raw_text, compiled_brief)) =
                    self.work_stage.revisions.retryable_submission(
                        &root_session_id,
                        &work_id,
                        &req_id,
                        edit_rev,
                    )
                else {
                    cx.notify();
                    return;
                };
                let title = self
                    .agent
                    .child_works(&root_session_id)
                    .into_iter()
                    .find(|w| w.work_id == work_id)
                    .map_or_else(
                        || self.t("chat.bg_task_fallback"),
                        |w| w.title,
                    );
                let target = crate::composer::ActiveRevisionTarget {
                    root_session_id,
                    work_id,
                    label: title,
                };
                let _ = self.dispatch_work_revision(
                    target,
                    raw_text,
                    compiled_brief,
                    cx,
                );
            }
            A::CheckRevisionReceipts {
                root_session_id,
                work_id,
            } => {
                self.sync_receipts();
                let phase =
                    self.work_stage.revisions.phase(&root_session_id, &work_id);
                let notice = match phase {
                    Some(crate::work_stage::WorkRevisionPhase::Accepted {
                        ..
                    }) => Some("work_stage.revision_accepted"),
                    Some(crate::work_stage::WorkRevisionPhase::Running {
                        ..
                    }) => Some("work_stage.revision_running"),
                    Some(crate::work_stage::WorkRevisionPhase::Unknown {
                        ..
                    }) => Some("work_stage.revision_unknown"),
                    _ => None,
                };
                self.emit_notice(notice, cx);
            }
            #[cfg(test)]
            A::OpenParentChat(session_id) => {
                self.return_to_router_stage(cx);
                self.open_session(&session_id, cx);
            }
        }
    }
}
