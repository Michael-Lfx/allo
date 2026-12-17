//! Bounded FIFO pending-selection queue and sequence-fenced resolution for
//! [`super::DialogueMemoryController`].
//!
//! Ensures rapid multi-item clicks drain serially in exact selection order
//! without dropping earlier `resolve_task` handles, enforces the 5-item cap
//! across committed + in-flight + queued items, and fences late callbacks
//! across cancels, re-selects, context switches, and accepted sends.

use std::collections::HashSet;

use flowy_composer::{MemoryPreviewDraft, MemoryPreviewToken};
use flowy_memory::{
    MAX_DIALOGUE_PREVIEW_ITEMS, PreviewItemStatus, PreviewSelectionRef,
    ScopedReadOutcome,
};
use gpui::Context;

use super::async_ops::{MAX_STALE_RETRIES, await_memory_op};
use super::controller::DialogueMemoryController;
use super::state::{DialogueMemoryEvent, LoadPhase, PendingSelection};

const MAX_RECENT_RESOLVED_TOKENS: usize = 16;

impl DialogueMemoryController {
    #[must_use]
    pub(crate) const fn selection_seq(&self) -> u64 {
        self.last_selection_seq
    }

    #[must_use]
    pub(crate) fn pending_selection_count(&self) -> usize {
        usize::from(self.in_flight_selection.is_some())
            + self.pending_selections.len()
    }

    #[must_use]
    pub(super) fn is_selection_pending(&self, item_id: &str) -> bool {
        self.in_flight_selection
            .as_ref()
            .is_some_and(|req| req.item_id == item_id)
            || self
                .pending_selections
                .iter()
                .any(|req| req.item_id == item_id)
    }

    #[must_use]
    pub(super) fn pending_selection_ids(&self) -> HashSet<String> {
        let mut ids = HashSet::with_capacity(self.pending_selection_count());
        if let Some(ref req) = self.in_flight_selection {
            ids.insert(req.item_id.clone());
        }
        for req in &self.pending_selections {
            ids.insert(req.item_id.clone());
        }
        ids
    }

    pub(super) fn record_resolved_token(
        &mut self,
        seq: u64,
        token: MemoryPreviewToken,
    ) {
        self.recent_resolved_tokens.push_back((seq, token));
        while self.recent_resolved_tokens.len() > MAX_RECENT_RESOLVED_TOKENS {
            self.recent_resolved_tokens.pop_front();
        }
    }

    pub(super) fn drop_all_pending_selections(&mut self) -> bool {
        let had_any = self.in_flight_selection.is_some()
            || !self.pending_selections.is_empty()
            || self.resolve_task.is_some();
        self.pending_selections.clear();
        self.in_flight_selection = None;
        self.resolve_task = None;
        self.recent_resolved_tokens.clear();
        self.isolated_qa_confirm = None;
        if had_any {
            self.last_selection_seq = self.last_selection_seq.wrapping_add(1);
        }
        had_any
    }

    fn bump_query_gen_preserving_picker(&mut self, cx: &Context<'_, Self>) {
        if self.picker_open && matches!(self.picker_phase, LoadPhase::Loading) {
            self.refresh_picker_candidates(0, cx);
        } else {
            self.bump_query_gen();
        }
    }

    fn remove_pending_matching(
        &mut self,
        predicate: impl Fn(&PendingSelection) -> bool,
    ) -> bool {
        let before = self.pending_selections.len();
        self.pending_selections.retain(|req| !predicate(req));
        let dropped_in_flight =
            self.in_flight_selection.as_ref().is_some_and(&predicate);
        if dropped_in_flight {
            self.in_flight_selection = None;
            self.resolve_task = None;
        }
        dropped_in_flight || self.pending_selections.len() != before
    }

    pub(crate) fn clear_pending_selections(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.drop_all_pending_selections() {
            self.bump_query_gen_preserving_picker(cx);
            cx.notify();
        }
    }

    pub(crate) fn discard_pending_selections_up_to(
        &mut self,
        max_seq: u64,
        cx: &mut Context<'_, Self>,
    ) -> Vec<MemoryPreviewToken> {
        let removed_pending =
            self.remove_pending_matching(|req| req.seq <= max_seq);
        let mut stale_tokens = Vec::new();
        self.recent_resolved_tokens.retain(|(seq, token)| {
            if *seq <= max_seq {
                stale_tokens.push(token.clone());
                false
            } else {
                true
            }
        });
        if removed_pending {
            self.bump_query_gen_preserving_picker(cx);
            self.pump_pending_selections(cx);
            cx.notify();
        }
        stale_tokens
    }

    pub(crate) fn cancel_pending_selection(
        &mut self,
        item_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let changed =
            self.remove_pending_matching(|req| req.item_id == item_id);
        let cleared_confirm = self.isolated_qa_confirm.take().is_some();
        if changed {
            self.pump_pending_selections(cx);
        }
        if changed || cleared_confirm {
            cx.notify();
        }
        changed
    }

    pub(super) fn restart_pending_selections_for_new_fence(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.resolve_task = None;
        if let Some(in_flight) = self.in_flight_selection.take() {
            self.pending_selections.push_front(in_flight);
        }
        self.pump_pending_selections(cx);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "candidate click carries explicit item key, revision, scope label, and selection count"
    )]
    pub(super) fn select_candidate(
        &mut self,
        item_id: String,
        row_rev: i64,
        scope_label: String,
        is_matter_scoped: bool,
        already_selected: bool,
        selected_count: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if self.binding_busy {
            return;
        }
        if already_selected {
            let _ = self.cancel_pending_selection(&item_id, cx);
            self.preview_notice = None;
            cx.emit(DialogueMemoryEvent::RemovePreviewItem(item_id));
            cx.notify();
            return;
        }
        if self.is_selection_pending(&item_id) {
            return;
        }
        if selected_count.saturating_add(self.pending_selection_count())
            >= MAX_DIALOGUE_PREVIEW_ITEMS
        {
            self.preview_notice = Some("memory.preview_limit_reached");
            cx.notify();
            return;
        }
        if self.service.is_none() {
            self.preview_notice = Some("memory.service_unavailable");
            cx.notify();
            return;
        }
        self.last_selection_seq =
            self.last_selection_seq.wrapping_add(1).max(1);
        let seq = self.last_selection_seq;
        self.preview_notice = None;
        self.pending_selections.push_back(PendingSelection {
            seq,
            item_id,
            row_rev,
            scope_label,
            is_matter_scoped,
            retry: 0,
        });
        self.pump_pending_selections(cx);
        cx.notify();
    }

    fn pump_pending_selections(&mut self, cx: &mut Context<'_, Self>) {
        if self.in_flight_selection.is_some() || self.binding_busy {
            return;
        }
        let Some(req) = self.pending_selections.pop_front() else {
            return;
        };
        let Some(service) = self.service.clone() else {
            self.drop_all_pending_selections();
            self.preview_notice = Some("memory.service_unavailable");
            cx.notify();
            return;
        };
        let expected_fence = self.fence.clone();
        let scope = self.effective_dialogue_scope();
        let service_gen = service.current_query_generation();
        let req_for_task = req.clone();
        self.in_flight_selection = Some(req);
        self.resolve_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(
                cx,
                service.resolve_dialogue_preview(
                    scope,
                    vec![PreviewSelectionRef {
                        item_id: req_for_task.item_id.clone(),
                        expected_rev: req_for_task.row_rev,
                    }],
                    service_gen,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence != expected_fence
                    || ctrl
                        .in_flight_selection
                        .as_ref()
                        .is_none_or(|active| active.seq != req_for_task.seq)
                {
                    return;
                }
                ctrl.in_flight_selection = None;
                ctrl.resolve_task = None;
                match res {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        match value.items.into_iter().next() {
                            Some(PreviewItemStatus::Valid(item))
                                if item.row_rev == req_for_task.row_rev =>
                            {
                                cx.emit(DialogueMemoryEvent::AddPreviewItem {
                                    seq: req_for_task.seq,
                                    draft: MemoryPreviewDraft {
                                        item_id: item.id,
                                        row_rev: item.row_rev,
                                        scope_label: req_for_task.scope_label,
                                        is_matter_scoped: req_for_task
                                            .is_matter_scoped,
                                        title: item.title,
                                        body: item.body,
                                    },
                                });
                            }
                            Some(
                                PreviewItemStatus::Valid(_)
                                | PreviewItemStatus::Updated { .. },
                            ) => {
                                ctrl.preview_notice =
                                    Some("memory.preview_item_updated");
                                if ctrl.picker_open {
                                    ctrl.refresh_picker_candidates(0, cx);
                                }
                            }
                            Some(PreviewItemStatus::Unavailable { .. })
                            | None => {
                                ctrl.preview_notice =
                                    Some("memory.preview_item_unavailable");
                                if ctrl.picker_open {
                                    ctrl.refresh_picker_candidates(0, cx);
                                }
                            }
                        }
                    }
                    Ok(ScopedReadOutcome::Stale { .. })
                        if req_for_task.retry < MAX_STALE_RETRIES =>
                    {
                        let mut retry_req = req_for_task;
                        retry_req.retry += 1;
                        ctrl.pending_selections.push_front(retry_req);
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) | Err(_) => {
                        ctrl.preview_notice = Some("memory.load_failed");
                        if ctrl.picker_open {
                            ctrl.refresh_picker_candidates(0, cx);
                        }
                    }
                }
                ctrl.pump_pending_selections(cx);
                cx.notify();
            });
        }));
    }
}
