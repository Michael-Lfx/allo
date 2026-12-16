//! Detail loading, read-only revision history, pause/resume status toggling,
//! honest forget confirmation, and WAL cleanup retry actions for [`LocalMemoryController`].

use flowy_memory::{
    CleanupState, ForgetItemInput, ForgetOutcome, ManageScope, MemoryError,
    MemoryResult, MemoryService, MemoryStatus, ScopedReadOutcome,
    SetItemStatusInput,
};
#[cfg(test)]
use flowy_memory::{MemoryHistoryEntry, MemoryItem};
use gpui::{AsyncApp, Context};

use super::local_memory_controller::{LocalMemoryController, LocalMemoryEvent};
use super::local_memory_state::{
    HistoryLoadState, MemoryDetailState, MemoryForgetState, MemoryPageBanner,
    MemoryPicker, UsageLoadState,
};
use crate::app::state::ActiveDialog;

/// Awaits a `MemoryService` future on GPUI's foreground executor without letting
/// the dedicated `"flowy-memory-store"` OS thread invoke `TestScheduler` wakers
/// during headless `#[gpui::test]` runs.
#[expect(
    clippy::future_not_send,
    reason = "runs exclusively on GPUI foreground cx.spawn tasks"
)]
pub(super) async fn await_memory_op<F>(cx: &AsyncApp, future: F) -> F::Output
where
    F: std::future::Future,
{
    #[cfg(not(test))]
    {
        let _ = cx;
        future.await
    }
    #[cfg(test)]
    {
        let mut pinned = std::pin::pin!(future);
        let noop_waker = std::task::Waker::noop();
        loop {
            {
                let mut poll_cx = std::task::Context::from_waker(noop_waker);
                if let std::task::Poll::Ready(output) =
                    pinned.as_mut().poll(&mut poll_cx)
                {
                    return output;
                }
            }
            cx.background_executor()
                .timer(std::time::Duration::from_millis(8))
                .await;
        }
    }
}

struct DetailFetchRequest {
    scope: ManageScope,
    item_id: String,
    include_archived: bool,
    detail_epoch: u64,
    sign_out_epoch: u64,
    preserve_error: bool,
    retry_count: u8,
}

impl LocalMemoryController {
    pub(super) fn open_detail(
        &mut self,
        item_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let Some(scope) = self.active_scope() else {
            return;
        };
        let subject_archived = self.active_scope_subject_archived();
        let include_archived = self.show_archived && subject_archived;
        self.picker = MemoryPicker::None;
        self.forget = None;
        self.detail_epoch = self.detail_epoch.wrapping_add(1);
        let req_detail_epoch = self.detail_epoch;
        let sign_out_epoch = self.sign_out_epoch;

        self.detail = Some(MemoryDetailState {
            scope: scope.clone(),
            item_id: item_id.clone(),
            include_archived,
            subject_archived,
            loading: true,
            item: None,
            source_excerpt: None,
            not_found: false,
            error: None,
            status_busy: false,
            history: HistoryLoadState::Collapsed,
            usage: UsageLoadState::Collapsed,
        });
        self.fetch_detail_async(
            svc,
            DetailFetchRequest {
                scope,
                item_id,
                include_archived,
                detail_epoch: req_detail_epoch,
                sign_out_epoch,
                preserve_error: false,
                retry_count: 0,
            },
            cx,
        );
        cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryDetail));
        cx.notify();
    }

    fn fetch_detail_async(
        &mut self,
        svc: MemoryService,
        req: DetailFetchRequest,
        cx: &Context<'_, Self>,
    ) {
        let generation = svc.current_query_generation();
        let svc_for_retry = svc.clone();
        let scope = req.scope.clone();
        let item_id = req.item_id.clone();
        let include_archived = req.include_archived;
        self.detail_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(
                cx,
                svc.get_manage_item_detail(
                    scope,
                    item_id,
                    include_archived,
                    generation,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != req.sign_out_epoch
                    || ctrl.detail_epoch != req.detail_epoch
                {
                    return;
                }
                let Some(detail) = ctrl.detail.as_mut() else {
                    return;
                };
                match result {
                    Ok(ScopedReadOutcome::Fresh {
                        value: Some(loaded),
                        ..
                    }) => {
                        detail.loading = false;
                        detail.item = Some(loaded.item);
                        detail.source_excerpt = loaded.source_excerpt;
                        detail.not_found = false;
                        if !req.preserve_error {
                            detail.error = None;
                        }
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Fresh { value: None, .. }) => {
                        detail.loading = false;
                        detail.item = None;
                        detail.source_excerpt = None;
                        detail.not_found = true;
                        if !req.preserve_error {
                            detail.error = None;
                        }
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if req.retry_count == 0 {
                            detail.loading = true;
                            ctrl.fetch_detail_async(
                                svc_for_retry,
                                DetailFetchRequest {
                                    retry_count: 1,
                                    ..req
                                },
                                cx,
                            );
                        } else {
                            detail.loading = false;
                            detail.error = Some("memory.load_error_generic");
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        detail.loading = false;
                        detail.error = Some("memory.load_error_generic");
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(super) fn toggle_detail_history(&mut self, cx: &mut Context<'_, Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if !matches!(detail.history, HistoryLoadState::Collapsed) {
            detail.history = HistoryLoadState::Collapsed;
            self.history_task = None;
            cx.notify();
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        let scope = detail.scope.clone();
        let item_id = detail.item_id.clone();
        let include_archived = detail.include_archived;
        detail.history = HistoryLoadState::Loading;
        self.history_epoch = self.history_epoch.wrapping_add(1);
        let req_history_epoch = self.history_epoch;
        let req_detail_epoch = self.detail_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.fetch_history_async(
            svc,
            (scope, item_id, include_archived),
            (req_detail_epoch, req_history_epoch, sign_out_epoch, 0),
            cx,
        );
        cx.notify();
    }

    fn fetch_history_async(
        &mut self,
        svc: MemoryService,
        target: (ManageScope, String, bool),
        fences: (u64, u64, u64, u8),
        cx: &Context<'_, Self>,
    ) {
        let (req_detail_epoch, req_history_epoch, sign_out_epoch, retry_count) =
            fences;
        let generation = svc.current_query_generation();
        let svc_for_retry = svc.clone();
        let (scope, item_id, include_archived) = target.clone();
        self.history_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(
                cx,
                svc.list_manage_item_history(
                    scope,
                    item_id,
                    include_archived,
                    generation,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.detail_epoch != req_detail_epoch
                    || ctrl.history_epoch != req_history_epoch
                {
                    return;
                }
                let Some(detail) = ctrl.detail.as_mut() else {
                    return;
                };
                match result {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        detail.history = HistoryLoadState::Loaded(value);
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if retry_count == 0 {
                            ctrl.fetch_history_async(
                                svc_for_retry,
                                target,
                                (
                                    req_detail_epoch,
                                    req_history_epoch,
                                    sign_out_epoch,
                                    1,
                                ),
                                cx,
                            );
                        } else {
                            detail.history = HistoryLoadState::Error;
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        detail.history = HistoryLoadState::Error;
                        cx.notify();
                    }
                }
            });
        }));
    }

    pub(super) fn toggle_detail_usage(&mut self, cx: &mut Context<'_, Self>) {
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if !matches!(detail.usage, UsageLoadState::Collapsed) {
            detail.usage = UsageLoadState::Collapsed;
            self.usage_task = None;
            cx.notify();
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        let scope = detail.scope.clone();
        let item_id = detail.item_id.clone();
        let include_archived = detail.include_archived;
        detail.usage = UsageLoadState::Loading;
        self.usage_epoch = self.usage_epoch.wrapping_add(1);
        let req_usage_epoch = self.usage_epoch;
        let req_detail_epoch = self.detail_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        let generation = svc.current_query_generation();
        self.usage_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(
                cx,
                svc.list_manage_item_usage(
                    scope,
                    item_id,
                    include_archived,
                    generation,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.detail_epoch != req_detail_epoch
                    || ctrl.usage_epoch != req_usage_epoch
                {
                    return;
                }
                let Some(detail) = ctrl.detail.as_mut() else {
                    return;
                };
                detail.usage = match result {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        UsageLoadState::Loaded(value)
                    }
                    _ => UsageLoadState::Error,
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn toggle_detail_item_status(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        if detail.status_busy || detail.subject_archived {
            return;
        }
        let Some(item) = detail.item.as_ref() else {
            return;
        };
        let next_status = match item.status {
            MemoryStatus::Active => MemoryStatus::Muted,
            MemoryStatus::Muted => MemoryStatus::Active,
        };
        let input = SetItemStatusInput {
            scope: detail.scope.clone(),
            item_id: item.id.clone(),
            expected_rev: item.row_rev,
            status: next_status,
        };
        detail.status_busy = true;
        detail.error = None;
        let req_detail_epoch = self.detail_epoch;
        let sign_out_epoch = self.sign_out_epoch;

        self.mutation_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(cx, svc.set_item_status(input)).await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                if ctrl.detail_epoch == req_detail_epoch
                    && let Some(detail) = ctrl.detail.as_mut()
                {
                    detail.status_busy = false;
                    match &result {
                        Ok(updated) => {
                            detail.item = Some(updated.clone());
                            detail.error = None;
                        }
                        Err(MemoryError::Conflict { .. }) => {
                            detail.error =
                                Some("memory.status_failed_conflict");
                        }
                        Err(MemoryError::NotFound) => {
                            detail.item = None;
                            detail.source_excerpt = None;
                            detail.not_found = true;
                        }
                        Err(_) => {
                            detail.error = Some("memory.save_failed");
                        }
                    }
                }
                ctrl.invalidate_and_reload_items(cx);
                if matches!(result, Err(MemoryError::Conflict { .. })) {
                    ctrl.refresh_open_detail(true, cx);
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn refresh_open_detail(
        &mut self,
        preserve_error: bool,
        cx: &Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let Some(detail) = self.detail.as_mut() else {
            return;
        };
        let scope = detail.scope.clone();
        let item_id = detail.item_id.clone();
        let include_archived = detail.include_archived;
        detail.loading = true;
        let req_detail_epoch = self.detail_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.fetch_detail_async(
            svc,
            DetailFetchRequest {
                scope,
                item_id,
                include_archived,
                detail_epoch: req_detail_epoch,
                sign_out_epoch,
                preserve_error,
                retry_count: 0,
            },
            cx,
        );
    }

    pub(super) fn open_forget_confirm(&mut self, cx: &mut Context<'_, Self>) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        let Some(item) = detail.item.as_ref() else {
            return;
        };
        self.forget = Some(MemoryForgetState {
            scope: detail.scope.clone(),
            item_id: item.id.clone(),
            title: item.title.clone(),
            expected_rev: item.row_rev,
            include_archived: detail.include_archived,
            has_source_excerpt: detail.source_excerpt.is_some(),
            busy: false,
            error: None,
        });
        cx.emit(LocalMemoryEvent::OpenDialog(
            ActiveDialog::MemoryForgetConfirm,
        ));
        cx.notify();
    }

    pub(super) fn cancel_forget_confirm(&mut self, cx: &mut Context<'_, Self>) {
        if self.forget.as_ref().is_some_and(|f| f.busy) {
            return;
        }
        self.forget = None;
        if self.detail.is_some() {
            cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryDetail));
        } else {
            cx.emit(LocalMemoryEvent::CloseDialog);
        }
        cx.notify();
    }

    pub(super) fn confirm_forget(&mut self, cx: &mut Context<'_, Self>) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let Some(forget) = self.forget.as_mut() else {
            return;
        };
        if forget.busy {
            return;
        }
        forget.busy = true;
        forget.error = None;
        let input = ForgetItemInput {
            scope: forget.scope.clone(),
            item_id: forget.item_id.clone(),
            expected_rev: forget.expected_rev,
            include_archived: forget.include_archived,
        };
        let sign_out_epoch = self.sign_out_epoch;
        let req_detail_epoch = self.detail_epoch;

        self.mutation_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(cx, svc.forget_item(input)).await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                ctrl.apply_forget_result(req_detail_epoch, result, cx);
            });
        }));
        cx.notify();
    }

    pub(super) fn apply_forget_result(
        &mut self,
        req_detail_epoch: u64,
        result: MemoryResult<ForgetOutcome>,
        cx: &mut Context<'_, Self>,
    ) {
        match result {
            Ok(outcome) => {
                // Commit succeeded: immediately withdraw detail, history, and cached list row.
                self.forget = None;
                self.detail = None;
                self.detail_task = None;
                self.history_task = None;
                self.usage_task = None;
                self.detail_epoch = self.detail_epoch.wrapping_add(1);
                self.history_epoch = self.history_epoch.wrapping_add(1);
                self.usage_epoch = self.usage_epoch.wrapping_add(1);
                self.items.retain(|item| item.id != outcome.item_id);
                self.cleanup_pending =
                    outcome.cleanup.state == CleanupState::Pending;
                self.pending_restore_focus =
                    Some(self.list_header_focus.clone());
                cx.emit(LocalMemoryEvent::CloseDialog);
                self.invalidate_and_reload_items(cx);
            }
            Err(MemoryError::Conflict { .. }) => {
                self.forget = None;
                if self.detail_epoch == req_detail_epoch
                    && let Some(detail) = self.detail.as_mut()
                {
                    detail.error = Some("memory.forget_failed_conflict");
                    detail.history = HistoryLoadState::Collapsed;
                    cx.emit(LocalMemoryEvent::OpenDialog(
                        ActiveDialog::MemoryDetail,
                    ));
                    self.invalidate_and_reload_items(cx);
                    self.refresh_open_detail(true, cx);
                } else {
                    cx.emit(LocalMemoryEvent::CloseDialog);
                    self.invalidate_and_reload_items(cx);
                }
            }
            Err(MemoryError::NotFound) => {
                self.forget = None;
                if self.detail_epoch == req_detail_epoch
                    && let Some(detail) = self.detail.as_mut()
                {
                    detail.item = None;
                    detail.source_excerpt = None;
                    detail.not_found = true;
                    detail.loading = false;
                    detail.error = None;
                    detail.history = HistoryLoadState::Collapsed;
                    cx.emit(LocalMemoryEvent::OpenDialog(
                        ActiveDialog::MemoryDetail,
                    ));
                } else {
                    cx.emit(LocalMemoryEvent::CloseDialog);
                }
                self.invalidate_and_reload_items(cx);
            }
            Err(_) => {
                if self.detail_epoch == req_detail_epoch
                    && let Some(forget) = self.forget.as_mut()
                {
                    forget.busy = false;
                    forget.error = Some("memory.forget_failed_generic");
                }
                cx.notify();
            }
        }
    }

    pub(super) fn check_cleanup_status(&mut self, cx: &Context<'_, Self>) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let sign_out_epoch = self.sign_out_epoch;
        self.cleanup_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(cx, svc.cleanup_status()).await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                if let Ok(report) = result {
                    ctrl.cleanup_pending =
                        report.state == CleanupState::Pending;
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn retry_cleanup(&mut self, cx: &mut Context<'_, Self>) {
        if self.cleanup_retrying {
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        self.cleanup_retrying = true;
        let sign_out_epoch = self.sign_out_epoch;
        self.cleanup_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(cx, svc.retry_cleanup()).await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                ctrl.cleanup_retrying = false;
                match result {
                    Ok(report) => {
                        ctrl.cleanup_pending =
                            report.state == CleanupState::Pending;
                        if !ctrl.cleanup_pending {
                            ctrl.page_banner =
                                Some(MemoryPageBanner::CleanupCompleted);
                        }
                    }
                    Err(_) => {
                        ctrl.cleanup_pending = true;
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn close_detail(&mut self, cx: &mut Context<'_, Self>) {
        self.detail = None;
        self.forget = None;
        self.detail_task = None;
        self.history_task = None;
        self.usage_task = None;
        self.detail_epoch = self.detail_epoch.wrapping_add(1);
        self.history_epoch = self.history_epoch.wrapping_add(1);
        self.usage_epoch = self.usage_epoch.wrapping_add(1);
        cx.emit(LocalMemoryEvent::CloseDialog);
        cx.notify();
    }

    /// Handles host-forwarded Escape / outside-click close requests for memory modals.
    pub(super) fn handle_dialog_close_request(
        &mut self,
        scope: &str,
        cx: &mut Context<'_, Self>,
    ) {
        match scope {
            "memory-forget-confirm" => self.cancel_forget_confirm(cx),
            "memory-discard-confirm" => self.cancel_discard_confirm(cx),
            "memory-detail" => self.close_detail(cx),
            "memory-editor" => self.request_close_item_editor(cx),
            "memory-subject-editor" => self.request_close_subject_editor(cx),
            _ => {}
        }
    }

    #[cfg(test)]
    pub(super) fn simulate_forget_outcome_for_test(
        &mut self,
        outcome: ForgetOutcome,
        cx: &mut Context<'_, Self>,
    ) {
        let epoch = self.detail_epoch;
        self.apply_forget_result(epoch, Ok(outcome), cx);
    }

    #[cfg(test)]
    pub(super) fn history_entries_for_test(
        &self,
    ) -> Option<&[MemoryHistoryEntry]> {
        match self.detail.as_ref().map(|d| &d.history) {
            Some(HistoryLoadState::Loaded(entries)) => Some(entries),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn detail_item_for_test(&self) -> Option<&MemoryItem> {
        self.detail.as_ref().and_then(|d| d.item.as_ref())
    }
}
