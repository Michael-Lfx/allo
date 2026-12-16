//! Fenced async `MemoryService` operations and composer-event application for
//! [`super::DialogueMemoryController`].

use std::time::Duration;

use flowy_agent::memory::{
    DEFAULT_PAGE_LIMIT, DialogueCandidateQuery, DialogueScope,
    MAX_DIALOGUE_PREVIEW_ITEMS, MemorySubject, PageRequest, PreviewItemStatus,
    PreviewSelectionRef, ScopedReadOutcome,
};
use flowy_composer::{
    ComposerView, MemoryPreviewAddOutcome, MemoryPreviewDraft,
    MemoryPreviewToken,
};
use gpui::{AsyncApp, Context, Entity};

use super::controller::DialogueMemoryController;
use super::state::{ContextFence, DialogueMemoryEvent, LoadPhase};

const MAX_STALE_RETRIES: u8 = 2;

/// Host-level action emitted back to `StudioPanel` after applying composer-local
/// preview updates inside [`apply_dialogue_memory_event`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DialogueMemoryHostAction {
    None,
    NewChat,
    OpenMemoryManagement,
    ClosePopovers,
    SessionsChanged,
}

/// Applies one [`DialogueMemoryEvent`] against `composer` and `controller`,
/// returning any residual shell action `StudioPanel` must execute.
pub fn apply_dialogue_memory_event(
    event: DialogueMemoryEvent,
    composer: &Entity<ComposerView>,
    controller: &Entity<DialogueMemoryController>,
    cx: &mut gpui::App,
) -> DialogueMemoryHostAction {
    match event {
        DialogueMemoryEvent::AddPreviewItem(draft) => {
            let outcome =
                composer.update(cx, |c, cx| c.add_memory_preview(draft, cx));
            if matches!(outcome, MemoryPreviewAddOutcome::LimitReached) {
                controller.update(cx, |dm, cx| {
                    dm.set_preview_notice(
                        Some("memory.preview_limit_reached"),
                        cx,
                    );
                });
            }
            DialogueMemoryHostAction::None
        }
        DialogueMemoryEvent::RemovePreviewItem(item_id) => {
            composer.update(cx, |c, cx| {
                let _ = c.remove_memory_preview(&item_id, cx);
            });
            DialogueMemoryHostAction::None
        }
        DialogueMemoryEvent::ClearPreview => {
            composer.update(cx, |c, cx| {
                let _ = c.clear_memory_preview(cx);
            });
            DialogueMemoryHostAction::None
        }
        DialogueMemoryEvent::ApplyRevalidation {
            checked,
            resolutions,
        } => {
            let report = composer.update(cx, |c, cx| {
                c.apply_memory_preview_revalidation(&checked, &resolutions, cx)
            });
            let notice = if report.updated_count > 0 {
                Some("memory.preview_item_updated")
            } else if report.removed_count > 0 {
                Some("memory.preview_item_unavailable")
            } else {
                None
            };
            if let Some(key) = notice {
                controller.update(cx, |dm, cx| {
                    dm.set_preview_notice(Some(key), cx);
                });
            }
            DialogueMemoryHostAction::None
        }
        DialogueMemoryEvent::RequestRevalidate => {
            trigger_composer_revalidation(composer, controller, cx);
            DialogueMemoryHostAction::None
        }
        DialogueMemoryEvent::NewChat => DialogueMemoryHostAction::NewChat,
        DialogueMemoryEvent::OpenMemoryManagement => {
            DialogueMemoryHostAction::OpenMemoryManagement
        }
        DialogueMemoryEvent::ClosePopovers => {
            DialogueMemoryHostAction::ClosePopovers
        }
        DialogueMemoryEvent::SessionMatterChanged => {
            DialogueMemoryHostAction::SessionsChanged
        }
    }
}

pub fn trigger_composer_revalidation(
    composer: &Entity<ComposerView>,
    controller: &Entity<DialogueMemoryController>,
    cx: &mut gpui::App,
) {
    let (tokens, refs) = {
        let view = composer.read(cx);
        (
            view.memory_preview_tokens(),
            view.memory_preview_selection_refs(),
        )
    };
    if !tokens.is_empty() {
        controller.update(cx, |dm, cx| {
            dm.revalidate_selection(tokens, refs, cx);
        });
    }
}

/// Polls a `MemoryService` future on GPUI's foreground executor without letting
/// the dedicated `"flowy-memory-store"` OS thread invoke `TestScheduler` wakers
/// during headless `#[gpui::test]` runs (including `flowy-app` tests where
/// `flowy-studio` is compiled without `cfg(test)`).
#[expect(
    clippy::future_not_send,
    reason = "runs exclusively on GPUI foreground cx.spawn tasks"
)]
async fn await_memory_op<F>(cx: &AsyncApp, future: F) -> F::Output
where
    F: std::future::Future,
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
            .timer(Duration::from_millis(4))
            .await;
    }
}

impl DialogueMemoryController {
    pub(super) fn revalidate_selection_inner(
        &mut self,
        checked: Vec<MemoryPreviewToken>,
        refs: Vec<PreviewSelectionRef>,
        retry: u8,
        cx: &Context<'_, Self>,
    ) {
        if checked.is_empty() || refs.is_empty() {
            return;
        }
        let Some(service) = self.service.clone() else {
            return;
        };
        let expected_fence = self.fence.clone();
        let scope = self.effective_dialogue_scope();
        let service_gen = service.current_query_generation();
        self.revalidate_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(
                cx,
                service.resolve_dialogue_preview(
                    scope,
                    refs.clone(),
                    service_gen,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence != expected_fence {
                    return;
                }
                match res {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        cx.emit(DialogueMemoryEvent::ApplyRevalidation {
                            checked,
                            resolutions: value.items,
                        });
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. })
                        if retry < MAX_STALE_RETRIES =>
                    {
                        ctrl.revalidate_selection_inner(
                            checked,
                            refs,
                            retry + 1,
                            cx,
                        );
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) | Err(_) => {}
                }
            });
        }));
    }

    pub(super) fn commit_bind_matter(
        &mut self,
        session_id: String,
        target_matter_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.bind_error = None;
        self.resolve_task = None;
        self.revalidate_task = None;
        self.bump_query_gen();
        let expected_fence = self.fence.clone();
        if target_matter_id.is_none() && self.service.is_none() {
            match self.agent.clear_session_matter_id(&session_id) {
                Ok(()) => self.finish_bind_success(expected_fence, None, cx),
                Err(err) => {
                    self.bind_error = Some(err);
                    cx.notify();
                }
            }
            return;
        }
        let Some(service) = self.service.clone() else {
            self.bind_error = Some("memory.service_unavailable");
            cx.notify();
            return;
        };
        let agent = self.agent.clone();
        self.binding_busy = true;
        cx.notify();
        self.bind_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(
                cx,
                agent.bind_session_matter(
                    &service,
                    &session_id,
                    target_matter_id,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                ctrl.binding_busy = false;
                if ctrl.fence != expected_fence {
                    return;
                }
                match res {
                    Ok(verified) => {
                        ctrl.finish_bind_success(expected_fence, verified, cx);
                    }
                    Err(err_key) => {
                        ctrl.bind_error = Some(err_key);
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn finish_bind_success(
        &mut self,
        expected_fence: ContextFence,
        verified: Option<MemorySubject>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.fence != expected_fence {
            return;
        }
        self.fence.matter_id = verified.as_ref().map(|s| s.id.clone());
        self.verified_matter = verified;
        self.verify_task = None;
        self.verify_pending = false;
        self.resolve_task = None;
        self.revalidate_task = None;
        self.picker_matter_items.clear();
        self.switch_confirm = None;
        self.bind_error = None;
        self.preview_notice = None;
        self.bump_query_gen();
        cx.emit(DialogueMemoryEvent::ClearPreview);
        cx.emit(DialogueMemoryEvent::ClosePopovers);
        cx.emit(DialogueMemoryEvent::SessionMatterChanged);
        if self.picker_open {
            self.refresh_picker_candidates(0, cx);
        } else {
            self.picker_task = None;
            if matches!(self.picker_phase, LoadPhase::Loading) {
                self.picker_phase = LoadPhase::Idle;
            }
        }
        cx.notify();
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
            self.preview_notice = None;
            cx.emit(DialogueMemoryEvent::RemovePreviewItem(item_id));
            cx.notify();
            return;
        }
        if selected_count >= MAX_DIALOGUE_PREVIEW_ITEMS {
            self.preview_notice = Some("memory.preview_limit_reached");
            cx.notify();
            return;
        }
        let Some(service) = self.service.clone() else {
            self.preview_notice = Some("memory.service_unavailable");
            cx.notify();
            return;
        };
        let expected_fence = self.fence.clone();
        let expected_query_gen = self.query_gen;
        let scope = self.effective_dialogue_scope();
        let service_gen = service.current_query_generation();
        self.resolve_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(
                cx,
                service.resolve_dialogue_preview(
                    scope,
                    vec![PreviewSelectionRef {
                        item_id: item_id.clone(),
                        expected_rev: row_rev,
                    }],
                    service_gen,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence != expected_fence
                    || ctrl.query_gen != expected_query_gen
                {
                    return;
                }
                match res {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        match value.items.into_iter().next() {
                            Some(PreviewItemStatus::Valid(item))
                                if item.row_rev == row_rev =>
                            {
                                ctrl.preview_notice = None;
                                cx.emit(DialogueMemoryEvent::AddPreviewItem(
                                    MemoryPreviewDraft {
                                        item_id: item.id,
                                        row_rev: item.row_rev,
                                        scope_label,
                                        is_matter_scoped,
                                        title: item.title,
                                        body: item.body,
                                    },
                                ));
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
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if ctrl.picker_open {
                            ctrl.refresh_picker_candidates(0, cx);
                        }
                    }
                    Err(_) => ctrl.preview_notice = Some("memory.load_failed"),
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn verify_bound_matter(&mut self, cx: &Context<'_, Self>) {
        let Some(matter_id) = self.fence.matter_id.clone() else {
            self.verified_matter = None;
            self.verify_pending = false;
            return;
        };
        let Some(service) = self.service.clone() else {
            self.verify_pending = false;
            return;
        };
        let expected_fence = self.fence.clone();
        self.verify_pending = true;
        self.verify_task = Some(cx.spawn(async move |weak, cx| {
            let res =
                await_memory_op(cx, service.verify_active_matter(matter_id))
                    .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence != expected_fence {
                    return;
                }
                ctrl.verify_pending = false;
                let prev_id =
                    ctrl.verified_matter.as_ref().map(|m| m.id.clone());
                ctrl.verified_matter = res.ok().flatten();
                let next_id =
                    ctrl.verified_matter.as_ref().map(|m| m.id.clone());
                if prev_id != next_id {
                    ctrl.picker_matter_items.clear();
                    if ctrl.picker_open {
                        ctrl.refresh_picker_candidates(0, cx);
                    } else {
                        ctrl.picker_task = None;
                        if matches!(ctrl.picker_phase, LoadPhase::Loading) {
                            ctrl.picker_phase = LoadPhase::Idle;
                        }
                    }
                    if next_id.is_none() {
                        cx.emit(DialogueMemoryEvent::RequestRevalidate);
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn load_active_matters(&mut self, cx: &Context<'_, Self>) {
        let Some(service) = self.service.clone() else {
            self.matters_phase = LoadPhase::Idle;
            return;
        };
        let expected_epoch = self.fence.service_epoch;
        let expected_route = self.fence.route_revision;
        self.matters_phase = LoadPhase::Loading;
        self.matters_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(cx, service.list_active_matters()).await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence.service_epoch != expected_epoch
                    || ctrl.fence.route_revision != expected_route
                {
                    return;
                }
                match res {
                    Ok(matters) => {
                        ctrl.matters = matters;
                        ctrl.matters_phase = LoadPhase::Ready;
                    }
                    Err(_) => {
                        ctrl.matters_phase =
                            LoadPhase::Error("memory.load_failed");
                    }
                }
                cx.notify();
            });
        }));
    }

    pub(super) fn refresh_picker_candidates(
        &mut self,
        retry: u8,
        cx: &Context<'_, Self>,
    ) {
        let Some(service) = self.service.clone() else {
            self.picker_phase = LoadPhase::Idle;
            return;
        };
        let expected_fence = self.fence.clone();
        let expected_query_gen = self.bump_query_gen();
        let search_query = self.search_text.clone();
        let matter_id = match self.effective_dialogue_scope() {
            DialogueScope::MatterAndGlobal { matter_id }
            | DialogueScope::Matter { matter_id } => Some(matter_id),
            DialogueScope::Global => None,
        };
        let service_gen = service.current_query_generation();
        self.last_seen_service_gen = service_gen;
        self.picker_phase = LoadPhase::Loading;
        self.picker_task = Some(cx.spawn(async move |weak, cx| {
            let page = PageRequest {
                limit: DEFAULT_PAGE_LIMIT,
                offset: 0,
            };
            let matter_res = if let Some(mid) = matter_id {
                Some(
                    await_memory_op(
                        cx,
                        service.list_dialogue_candidates(
                            DialogueCandidateQuery {
                                scope: DialogueScope::Matter { matter_id: mid },
                                search_query: search_query.clone(),
                                page,
                            },
                            service_gen,
                        ),
                    )
                    .await,
                )
            } else {
                None
            };
            let global_res = await_memory_op(
                cx,
                service.list_dialogue_candidates(
                    DialogueCandidateQuery {
                        scope: DialogueScope::Global,
                        search_query,
                        page,
                    },
                    service_gen,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.fence != expected_fence
                    || ctrl.query_gen != expected_query_gen
                {
                    return;
                }
                let matter_items = match matter_res {
                    None => Vec::new(),
                    Some(Ok(ScopedReadOutcome::Fresh { value, .. })) => {
                        value.items
                    }
                    Some(Ok(ScopedReadOutcome::Stale { .. })) => {
                        if retry < MAX_STALE_RETRIES {
                            ctrl.refresh_picker_candidates(retry + 1, cx);
                        } else {
                            ctrl.picker_phase =
                                LoadPhase::Error("memory.load_failed");
                            cx.notify();
                        }
                        return;
                    }
                    Some(Err(_)) => {
                        ctrl.picker_phase =
                            LoadPhase::Error("memory.load_failed");
                        cx.notify();
                        return;
                    }
                };
                match global_res {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        ctrl.picker_matter_items = matter_items;
                        ctrl.picker_global_items = value.items;
                        ctrl.picker_phase = LoadPhase::Ready;
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if retry < MAX_STALE_RETRIES {
                            ctrl.refresh_picker_candidates(retry + 1, cx);
                        } else {
                            ctrl.picker_phase =
                                LoadPhase::Error("memory.load_failed");
                            cx.notify();
                        }
                        return;
                    }
                    Err(_) => {
                        ctrl.picker_phase =
                            LoadPhase::Error("memory.load_failed");
                    }
                }
                cx.notify();
            });
        }));
    }
}
