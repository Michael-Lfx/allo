//! Fenced async controller (`Entity<DialogueMemoryController>`) owning root
//! session matter-binding queries, searchable `DialogueScope` candidate loading,
//! full-body preview resolution, and revision revalidation for `StudioPanel`.

use std::collections::{HashSet, VecDeque};

use flowy_agent::AgentHandle;
use flowy_composer::MemoryPreviewToken;
use flowy_i18n::I18n;
use flowy_memory::{
    DialogueScope, MemoryItemSummary, MemoryService, MemorySubject,
    PreviewSelectionRef,
};
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Subscription,
    Task, Window, prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState};

use super::isolated_qa::{IsolatedQaBannerState, IsolatedQaConfirmDraft};
use super::matter_selector_view;
use super::memory_picker_view;
use super::state::{
    ContextFence, DialogueMemoryEvent, LoadPhase, MatterSwitchConfirm,
    PendingSelection,
};

pub struct DialogueMemoryController {
    pub(super) agent: AgentHandle,
    pub(super) service: Option<MemoryService>,
    open_failed: bool,
    pub(super) fence: ContextFence,
    pub(super) last_seen_service_gen: u64,
    pub(super) last_seen_mutation_epoch: u64,
    pub(super) query_gen: u64,
    pub(super) matters: Vec<MemorySubject>,
    pub(super) matters_phase: LoadPhase,
    pub(super) verified_matter: Option<MemorySubject>,
    pub(super) verify_pending: bool,
    pub(super) binding_busy: bool,
    pub(super) bind_error: Option<&'static str>,
    search_query: Entity<InputState>,
    pending_search_clear: bool,
    pub(super) search_text: String,
    pub(super) picker_phase: LoadPhase,
    pub(super) picker_matter_items: Vec<MemoryItemSummary>,
    pub(super) picker_global_items: Vec<MemoryItemSummary>,
    pub(super) preview_notice: Option<&'static str>,
    pub(super) switch_confirm: Option<MatterSwitchConfirm>,
    switch_cancel_focus: FocusHandle,
    pub(super) isolated_qa_confirm: Option<IsolatedQaConfirmDraft>,
    pub(super) isolated_qa_cancel_focus: FocusHandle,
    pub(super) isolated_qa_banner: Option<IsolatedQaBannerState>,
    pub(super) isolated_qa_task: Option<Task<()>>,
    pub(super) isolated_qa_abort: Option<Box<dyn FnOnce() + Send>>,
    selector_open: bool,
    pub(super) picker_open: bool,
    pub(super) matters_task: Option<Task<()>>,
    pub(super) verify_task: Option<Task<()>>,
    pub(super) bind_task: Option<Task<()>>,
    pub(super) picker_task: Option<Task<()>>,
    pub(super) resolve_task: Option<Task<()>>,
    pub(super) in_flight_selection: Option<PendingSelection>,
    pub(super) pending_selections: VecDeque<PendingSelection>,
    pub(super) recent_resolved_tokens: VecDeque<(u64, MemoryPreviewToken)>,
    pub(super) last_selection_seq: u64,
    pub(super) revalidate_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl std::fmt::Debug for DialogueMemoryController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DialogueMemoryController")
            .field("fence", &self.fence)
            .field("query_gen", &self.query_gen)
            .field("open_failed", &self.open_failed)
            .field("selector_open", &self.selector_open)
            .field("picker_open", &self.picker_open)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<DialogueMemoryEvent> for DialogueMemoryController {}

impl DialogueMemoryController {
    pub(crate) fn new(
        agent: AgentHandle,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let search_query = cx.new(|cx| InputState::new(window, cx));
        let search_sub = cx.subscribe(
            &search_query,
            |ctrl, state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let next = state.read(cx).value().to_string();
                    if ctrl.search_text != next {
                        ctrl.search_text = next;
                        if ctrl.picker_open {
                            ctrl.refresh_picker_candidates(0, cx);
                        }
                        cx.notify();
                    }
                }
            },
        );
        let fence = ContextFence {
            session_id: None,
            matter_id: None,
            service_epoch: agent.service_epoch(),
            route_revision: agent.route_revision(),
        };
        Self {
            agent,
            service: None,
            open_failed: false,
            fence,
            last_seen_service_gen: 0,
            last_seen_mutation_epoch: 0,
            query_gen: 1,
            matters: Vec::new(),
            matters_phase: LoadPhase::Idle,
            verified_matter: None,
            verify_pending: false,
            binding_busy: false,
            bind_error: None,
            search_query,
            pending_search_clear: false,
            search_text: String::new(),
            picker_phase: LoadPhase::Idle,
            picker_matter_items: Vec::new(),
            picker_global_items: Vec::new(),
            preview_notice: None,
            switch_confirm: None,
            switch_cancel_focus: cx.focus_handle(),
            isolated_qa_confirm: None,
            isolated_qa_cancel_focus: cx.focus_handle(),
            isolated_qa_banner: None,
            isolated_qa_task: None,
            isolated_qa_abort: None,
            selector_open: false,
            picker_open: false,
            matters_task: None,
            verify_task: None,
            bind_task: None,
            picker_task: None,
            resolve_task: None,
            in_flight_selection: None,
            pending_selections: VecDeque::new(),
            recent_resolved_tokens: VecDeque::new(),
            last_selection_seq: 0,
            revalidate_task: None,
            _subscriptions: vec![search_sub],
        }
    }

    pub(crate) fn set_service(
        &mut self,
        service: Option<MemoryService>,
        open_failed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let changed = self.open_failed != open_failed
            || self.service.is_some() != service.is_some();
        self.open_failed = open_failed;
        self.service = service;
        if changed {
            self.last_seen_service_gen = self
                .service
                .as_ref()
                .map_or(0, MemoryService::current_query_generation);
            self.last_seen_mutation_epoch = self
                .service
                .as_ref()
                .map_or(0, MemoryService::current_mutation_epoch);
            self.clear_isolated_qa_state();
            if self.service.is_some() {
                if self.fence.matter_id.is_some() {
                    self.verify_bound_matter(cx);
                }
                if self.selector_open
                    || (self.fence.matter_id.is_some()
                        && self.matters_phase == LoadPhase::Idle)
                {
                    self.load_active_matters(cx);
                }
                if self.picker_open {
                    self.refresh_picker_candidates(0, cx);
                }
            } else {
                self.verify_task = None;
                self.verify_pending = false;
                self.verified_matter = None;
                self.drop_all_pending_selections();
            }
            cx.notify();
        }
    }

    #[must_use]
    pub(crate) const fn is_available_for_ui(&self) -> bool {
        self.service.is_some() || self.open_failed
    }

    #[must_use]
    pub(crate) const fn preview_notice(&self) -> Option<&'static str> {
        self.preview_notice
    }

    pub(crate) fn set_preview_notice(
        &mut self,
        notice: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.preview_notice != notice {
            self.preview_notice = notice;
            cx.notify();
        }
    }

    #[must_use]
    pub(crate) const fn has_switch_confirm(&self) -> bool {
        self.switch_confirm.is_some()
    }

    pub(crate) fn cancel_switch_confirm(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.switch_confirm.is_none() || self.binding_busy {
            return false;
        }
        self.switch_confirm = None;
        self.bind_error = None;
        cx.notify();
        true
    }

    pub(crate) fn apply_pending_inputs(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if std::mem::take(&mut self.pending_search_clear) {
            self.search_query.update(cx, |state, cx| {
                state.set_value("", window, cx);
            });
        }
    }

    #[must_use]
    pub(crate) const fn popover_visibility_matches(
        &self,
        selector_open: bool,
        picker_open: bool,
    ) -> bool {
        self.selector_open == selector_open && self.picker_open == picker_open
    }

    pub(crate) fn set_popover_visibility(
        &mut self,
        selector_open: bool,
        picker_open: bool,
        cx: &Context<'_, Self>,
    ) {
        let selector_opened = selector_open && !self.selector_open;
        let picker_opened = picker_open && !self.picker_open;
        self.selector_open = selector_open;
        self.picker_open = picker_open;
        if selector_opened {
            self.bind_error = None;
            self.load_active_matters(cx);
        } else if !selector_open && self.fence.matter_id.is_none() {
            self.matters_task = None;
            if matches!(self.matters_phase, LoadPhase::Loading) {
                self.matters_phase = LoadPhase::Idle;
            }
        }
        if picker_opened {
            self.refresh_picker_candidates(0, cx);
        } else if !picker_open {
            self.picker_task = None;
            if matches!(self.picker_phase, LoadPhase::Loading) {
                self.picker_phase = LoadPhase::Idle;
            }
        }
    }

    /// Synchronizes `(session_id, matter_id, service_epoch, route_revision)`
    /// against `AgentHandle`. Returns `(should_clear_preview, should_revalidate)`.
    pub(crate) fn sync_context(
        &mut self,
        session_id: Option<String>,
        preserve_on_home_promotion: bool,
        cx: &mut Context<'_, Self>,
    ) -> (bool, bool) {
        let matter_id = session_id
            .as_deref()
            .and_then(|sid| self.agent.session_matter_id(sid));
        let service_epoch = self.agent.service_epoch();
        let route_revision = self.agent.route_revision();

        let epoch_or_route_changed = service_epoch != self.fence.service_epoch
            || route_revision != self.fence.route_revision;
        let session_changed = session_id != self.fence.session_id;
        let matter_changed = matter_id != self.fence.matter_id;
        let promoted_from_draft = preserve_on_home_promotion
            && !epoch_or_route_changed
            && self.fence.session_id.is_none()
            && session_id.is_some()
            && matter_id.is_none();

        let mut should_clear = false;
        let mut should_revalidate = false;

        if epoch_or_route_changed || session_changed || matter_changed {
            self.fence = ContextFence {
                session_id,
                matter_id: matter_id.clone(),
                service_epoch,
                route_revision,
            };
            self.bump_query_gen();
            self.verify_task = None;
            self.verify_pending = false;
            self.bind_task = None;
            self.picker_task = None;
            self.revalidate_task = None;
            self.picker_phase = LoadPhase::Idle;
            self.picker_matter_items.clear();
            self.picker_global_items.clear();
            if epoch_or_route_changed {
                self.matters_task = None;
                self.matters.clear();
                self.matters_phase = LoadPhase::Idle;
            }
            if epoch_or_route_changed || session_changed {
                self.search_text.clear();
                self.pending_search_clear = true;
            }
            self.binding_busy = false;
            self.bind_error = None;
            self.switch_confirm = None;
            self.clear_isolated_qa_state();
            if self.verified_matter.as_ref().map(|m| m.id.as_str())
                != matter_id.as_deref()
            {
                self.verified_matter = None;
            }
            if matter_id.is_some() {
                self.verify_bound_matter(cx);
            }
            let service_gen_stale = self.service.as_ref().is_some_and(|svc| {
                svc.current_query_generation() != self.last_seen_service_gen
            });
            if service_gen_stale && !self.selector_open && matter_id.is_none() {
                self.matters_task = None;
                self.matters.clear();
                self.matters_phase = LoadPhase::Idle;
            }
            if self.selector_open
                || (matter_id.is_some()
                    && (self.matters_phase == LoadPhase::Idle
                        || service_gen_stale))
            {
                self.load_active_matters(cx);
            }
            if self.picker_open {
                self.refresh_picker_candidates(0, cx);
            }
            should_clear = epoch_or_route_changed
                || (session_changed && !promoted_from_draft)
                || matter_changed;
            if should_clear {
                self.drop_all_pending_selections();
                self.preview_notice = None;
            } else if promoted_from_draft {
                self.restart_pending_selections_for_new_fence(cx);
            }
            cx.notify();
        } else if let Some(service) = self.service.clone() {
            let current_mut_epoch = service.current_mutation_epoch();
            if current_mut_epoch != self.last_seen_mutation_epoch {
                self.last_seen_mutation_epoch = current_mut_epoch;
                if self.clear_isolated_qa_state() {
                    cx.notify();
                }
            }
            let current_gen = service.current_query_generation();
            if current_gen != self.last_seen_service_gen {
                self.last_seen_service_gen = current_gen;
                if self.fence.matter_id.is_some() {
                    self.verify_bound_matter(cx);
                }
                if self.selector_open || self.fence.matter_id.is_some() {
                    self.load_active_matters(cx);
                } else {
                    self.matters_task = None;
                    self.matters.clear();
                    self.matters_phase = LoadPhase::Idle;
                }
                if self.picker_open {
                    self.refresh_picker_candidates(0, cx);
                }
                should_revalidate = true;
            } else if self.fence.matter_id.is_some()
                && self.matters_phase == LoadPhase::Idle
            {
                self.load_active_matters(cx);
            }
        }
        (should_clear, should_revalidate)
    }

    pub(crate) fn reset_for_sign_out(&mut self, cx: &mut Context<'_, Self>) {
        self.fence = ContextFence {
            session_id: self.agent.active_session_id(),
            matter_id: None,
            service_epoch: self.agent.service_epoch(),
            route_revision: self.agent.route_revision(),
        };
        self.bump_query_gen();
        self.matters_task = None;
        self.verify_task = None;
        self.verify_pending = false;
        self.bind_task = None;
        self.picker_task = None;
        self.drop_all_pending_selections();
        self.revalidate_task = None;
        self.matters_phase = LoadPhase::Idle;
        self.picker_phase = LoadPhase::Idle;
        self.matters.clear();
        self.search_text.clear();
        self.pending_search_clear = true;
        self.binding_busy = false;
        self.bind_error = None;
        self.verified_matter = None;
        self.switch_confirm = None;
        self.clear_isolated_qa_state();
        self.preview_notice = None;
        self.selector_open = false;
        self.picker_open = false;
        self.picker_matter_items.clear();
        self.picker_global_items.clear();
        cx.notify();
    }

    pub(crate) fn revalidate_selection(
        &mut self,
        checked: Vec<MemoryPreviewToken>,
        refs: Vec<PreviewSelectionRef>,
        cx: &Context<'_, Self>,
    ) {
        self.revalidate_selection_inner(checked, refs, 0, cx);
    }

    #[must_use]
    pub(crate) fn effective_dialogue_scope(&self) -> DialogueScope {
        if self.fence.session_id.is_some()
            && let Some(ref verified) = self.verified_matter
            && !verified.archived
            && self.fence.matter_id.as_deref() == Some(verified.id.as_str())
        {
            DialogueScope::MatterAndGlobal {
                matter_id: verified.id.clone(),
            }
        } else {
            DialogueScope::Global
        }
    }

    pub(crate) fn render_selector_trigger(
        controller: &Entity<Self>,
        open: bool,
        i18n: &I18n,
        theme: ResolvedTheme,
        ui_ctx: &UiContext,
        cx: &App,
        on_toggle: impl Fn(&mut Window, &mut App) + 'static,
    ) -> AnyElement {
        matter_selector_view::render_matter_selector_trigger(
            controller, open, i18n, theme, ui_ctx, cx, on_toggle,
        )
    }

    pub(crate) fn render_selector_popover(
        controller: &Entity<Self>,
        selected_preview_count: usize,
        i18n: &I18n,
        theme: ResolvedTheme,
        cx: &App,
    ) -> AnyElement {
        matter_selector_view::render_matter_selector_popover(
            controller,
            selected_preview_count,
            i18n,
            theme,
            cx,
        )
    }

    pub(crate) fn render_picker_popover(
        controller: &Entity<Self>,
        selected_ids: &HashSet<String>,
        max_height_px: f32,
        i18n: &I18n,
        theme: ResolvedTheme,
        cx: &App,
    ) -> AnyElement {
        memory_picker_view::render_memory_picker_popover(
            controller,
            selected_ids,
            max_height_px,
            i18n,
            theme,
            cx,
        )
    }

    pub(crate) fn render_switch_confirm_modal(
        controller: &Entity<Self>,
        i18n: &I18n,
        theme: ResolvedTheme,
        ui_ctx: &UiContext,
        cx: &App,
    ) -> Option<AnyElement> {
        matter_selector_view::render_switch_confirm_modal(
            controller, i18n, theme, ui_ctx, cx,
        )
    }

    pub(super) fn raw_matter_id(&self) -> Option<&str> {
        self.fence.matter_id.as_deref()
    }

    pub(super) const fn verified_matter(&self) -> Option<&MemorySubject> {
        self.verified_matter.as_ref()
    }

    pub(super) const fn is_verifying_matter(&self) -> bool {
        self.verify_pending
    }

    pub(super) fn active_matters(&self) -> &[MemorySubject] {
        &self.matters
    }

    pub(super) const fn matters_phase(&self) -> LoadPhase {
        self.matters_phase
    }

    pub(super) const fn is_binding_busy(&self) -> bool {
        self.binding_busy
    }

    pub(super) const fn bind_error(&self) -> Option<&'static str> {
        self.bind_error
    }

    pub(super) const fn is_open_failed(&self) -> bool {
        self.open_failed
    }

    pub(super) const fn switch_confirm(&self) -> Option<&MatterSwitchConfirm> {
        self.switch_confirm.as_ref()
    }

    pub(super) const fn switch_cancel_focus(&self) -> &FocusHandle {
        &self.switch_cancel_focus
    }

    pub(super) const fn search_query(&self) -> &Entity<InputState> {
        &self.search_query
    }

    pub(super) fn search_text(&self) -> &str {
        &self.search_text
    }

    pub(super) const fn picker_phase(&self) -> LoadPhase {
        self.picker_phase
    }

    pub(super) fn picker_matter_items(&self) -> &[MemoryItemSummary] {
        &self.picker_matter_items
    }

    pub(super) fn picker_global_items(&self) -> &[MemoryItemSummary] {
        &self.picker_global_items
    }

    pub(super) fn clear_search(&mut self, cx: &mut Context<'_, Self>) {
        if self.search_text.is_empty() && !self.pending_search_clear {
            return;
        }
        self.search_text.clear();
        self.pending_search_clear = true;
        if self.picker_open {
            self.refresh_picker_candidates(0, cx);
        }
        cx.notify();
    }

    pub(super) fn request_new_chat(&mut self, cx: &mut Context<'_, Self>) {
        self.switch_confirm = None;
        self.bind_error = None;
        cx.emit(DialogueMemoryEvent::ClosePopovers);
        cx.emit(DialogueMemoryEvent::NewChat);
        cx.notify();
    }

    pub(super) fn request_open_management(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.switch_confirm = None;
        self.clear_isolated_qa_state();
        cx.emit(DialogueMemoryEvent::ClosePopovers);
        cx.emit(DialogueMemoryEvent::OpenMemoryManagement);
        cx.notify();
    }

    pub(super) fn request_select_matter(
        &mut self,
        target_matter_id: Option<String>,
        selected_preview_count: usize,
        cx: &mut Context<'_, Self>,
    ) {
        if self.binding_busy {
            return;
        }
        let Some(session_id) = self.fence.session_id.clone() else {
            return;
        };
        if target_matter_id == self.fence.matter_id {
            cx.emit(DialogueMemoryEvent::ClosePopovers);
            return;
        }
        self.bind_error = None;
        if selected_preview_count > 0 {
            let target_name = target_matter_id.as_deref().and_then(|id| {
                self.matters.iter().find(|m| m.id == id).map(|m| {
                    matter_selector_view::disambiguated_matter_name(
                        m,
                        &self.matters,
                    )
                })
            });
            self.switch_confirm = Some(MatterSwitchConfirm {
                session_id,
                target_matter_id,
                target_name,
                selected_count: selected_preview_count,
            });
            cx.emit(DialogueMemoryEvent::ClosePopovers);
            cx.notify();
        } else {
            self.commit_bind_matter(session_id, target_matter_id, cx);
        }
    }

    pub(super) fn confirm_switch_matter(&mut self, cx: &mut Context<'_, Self>) {
        if self.binding_busy {
            return;
        }
        let Some(confirm) = self.switch_confirm.clone() else {
            return;
        };
        self.commit_bind_matter(
            confirm.session_id,
            confirm.target_matter_id,
            cx,
        );
    }

    pub(super) fn bump_query_gen(&mut self) -> u64 {
        self.query_gen = self.query_gen.wrapping_add(1).max(1);
        self.query_gen
    }
}

#[cfg(test)]
impl DialogueMemoryController {
    pub(crate) fn test_trigger_select_matter(
        &mut self,
        target_matter_id: Option<String>,
        selected_preview_count: usize,
        cx: &mut Context<'_, Self>,
    ) {
        self.request_select_matter(
            target_matter_id,
            selected_preview_count,
            cx,
        );
    }

    pub(crate) fn test_confirm_switch(&mut self, cx: &mut Context<'_, Self>) {
        self.confirm_switch_matter(cx);
    }

    pub(crate) fn test_set_search(
        &mut self,
        query: &str,
        cx: &Context<'_, Self>,
    ) {
        self.search_text = query.to_owned();
        self.refresh_picker_candidates(0, cx);
    }

    pub(crate) fn test_picker_ids(&self) -> (Vec<String>, Vec<String>) {
        (
            self.picker_matter_items
                .iter()
                .map(|i| i.id.clone())
                .collect(),
            self.picker_global_items
                .iter()
                .map(|i| i.id.clone())
                .collect(),
        )
    }

    pub(crate) fn test_picker_ready(&self) -> bool {
        self.picker_phase == LoadPhase::Ready
    }

    pub(crate) fn test_select_candidate(
        &mut self,
        item_id: &str,
        row_rev: i64,
        is_matter_scoped: bool,
        already_selected: bool,
        selected_count: usize,
        cx: &mut Context<'_, Self>,
    ) {
        self.select_candidate(
            item_id.to_owned(),
            row_rev,
            if is_matter_scoped {
                "当前事项".to_owned()
            } else {
                "全局".to_owned()
            },
            is_matter_scoped,
            already_selected,
            selected_count,
            cx,
        );
    }

    pub(crate) fn test_verified_matter_id(&self) -> Option<&str> {
        self.verified_matter.as_ref().map(|m| m.id.as_str())
    }

    pub(crate) const fn test_is_verifying_matter(&self) -> bool {
        self.verify_pending
    }

    pub(crate) const fn test_bind_error(&self) -> Option<&'static str> {
        self.bind_error
    }

    pub(crate) fn test_search_text(&self) -> &str {
        &self.search_text
    }

    pub(crate) const fn test_popover_flags(&self) -> (bool, bool) {
        (self.selector_open, self.picker_open)
    }

    pub(crate) fn test_set_load_error(
        &mut self,
        key: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker_phase = LoadPhase::Error(key);
        self.matters_phase = LoadPhase::Error(key);
        cx.notify();
    }
}
