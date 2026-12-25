//! Background-serialized local memory controller (`Entity<LocalMemoryController>`).
//!
//! Coordinates scoped `MemoryService` queries, generation/epoch fencing,
//! optimistic-lock mutations, honest forget + WAL cleanup retry, and sign-out reset.

use std::fmt;
use std::path::PathBuf;

use flowy_memory::{
    DEFAULT_PAGE_LIMIT, ManageItemQuery, ManageScope, MemoryItemSummary,
    MemoryResult, MemoryService, MemorySubject, PageRequest, ScopedReadOutcome,
    SubjectKind,
};
use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Subscription, Task, Window,
    prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState, TextareaState};

use super::detail_actions::await_memory_op;
use super::state::{
    DiscardReturnTarget, MemoryDetailState, MemoryEditorState,
    MemoryForgetState, MemoryLoadErrorKind, MemoryLoadState, MemoryPageBanner,
    MemoryPicker, MemorySubjectEditorState, MemoryTab,
    NARROW_LAYOUT_BREAKPOINT,
};
use crate::app::state::{ActiveDialog, PendingInputQueue};

/// Host-level side effects emitted by [`LocalMemoryController`].
#[derive(Clone, Debug)]
pub(in crate::app::personalization) enum LocalMemoryEvent {
    OpenDialog(ActiveDialog),
    CloseDialog,
    CloseManagementPage,
}

/// Owns all transient UI state, input models, focus handles, and async tasks
/// for the native GPUI Memory Management page.
pub(in crate::app) struct LocalMemoryController {
    pub(super) db_path: PathBuf,
    pub(super) service: Option<MemoryService>,
    pub(super) open_error: Option<MemoryLoadErrorKind>,
    pub(super) pending_inputs: PendingInputQueue,
    pub(super) sign_out_epoch: u64,
    pub(super) query_epoch: u64,
    pub(super) subjects_epoch: u64,
    pub(super) detail_epoch: u64,
    pub(super) history_epoch: u64,
    pub(super) usage_epoch: u64,
    pub(super) editor_epoch: u64,
    pub(super) opening: bool,
    pub(super) subject_mutation_busy: bool,
    pub(super) tab: MemoryTab,
    pub(super) is_narrow: bool,
    pub(super) narrow_pane_open: bool,
    pub(super) search_text: String,
    pub(super) show_muted: bool,
    pub(super) show_archived: bool,
    pub(super) matters: Vec<MemorySubject>,
    pub(super) contacts: Vec<MemorySubject>,
    pub(super) selected_matter_id: Option<String>,
    pub(super) selected_contact_id: Option<String>,
    pub(super) contact_scope_matter_id: Option<String>,
    pub(super) load_state: MemoryLoadState,
    pub(super) items: Vec<MemoryItemSummary>,
    pub(super) has_more: bool,
    pub(super) loading_more: bool,
    pub(super) cleanup_pending: bool,
    pub(super) cleanup_retrying: bool,
    pub(super) page_banner: Option<MemoryPageBanner>,
    pub(super) picker: MemoryPicker,
    pub(super) detail: Option<MemoryDetailState>,
    pub(super) forget: Option<MemoryForgetState>,
    pub(super) editor: Option<MemoryEditorState>,
    pub(super) subject_editor: Option<MemorySubjectEditorState>,
    pub(super) discard_target: Option<DiscardReturnTarget>,
    pub(super) editor_context_matter_id: Option<String>,
    pub(super) list_header_focus: FocusHandle,
    pub(super) forget_cancel_focus: FocusHandle,
    pub(super) discard_keep_focus: FocusHandle,
    pub(super) pending_restore_focus: Option<FocusHandle>,
    pub(super) search_query: Entity<InputState>,
    pub(super) item_title: Entity<InputState>,
    pub(super) item_body: Entity<TextareaState>,
    pub(super) subject_name: Entity<InputState>,
    pub(super) contact_org: Entity<InputState>,
    pub(super) open_task: Option<Task<()>>,
    pub(super) subjects_task: Option<Task<()>>,
    pub(super) items_task: Option<Task<()>>,
    pub(super) detail_task: Option<Task<()>>,
    pub(super) history_task: Option<Task<()>>,
    pub(super) usage_task: Option<Task<()>>,
    pub(super) conflict_task: Option<Task<()>>,
    pub(super) mutation_task: Option<Task<()>>,
    pub(super) subject_action_task: Option<Task<()>>,
    pub(super) cleanup_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for LocalMemoryController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalMemoryController")
            .field("tab", &self.tab)
            .field("load_state", &self.load_state)
            .field("items_len", &self.items.len())
            .field("cleanup_pending", &self.cleanup_pending)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<LocalMemoryEvent> for LocalMemoryController {}

impl LocalMemoryController {
    pub(in crate::app::personalization) fn new(
        db_path: PathBuf,
        initial_service: MemoryResult<MemoryService>,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let (service, open_error) = match initial_service {
            Ok(svc) => (Some(svc), None),
            Err(err) => (None, Some(MemoryLoadErrorKind::from_error(&err))),
        };
        let search_query = cx.new(|cx| InputState::new(window, cx));
        let item_title = cx.new(|cx| InputState::new(window, cx));
        let item_body = cx.new(|cx| TextareaState::new(window, cx));
        let subject_name = cx.new(|cx| InputState::new(window, cx));
        let contact_org = cx.new(|cx| InputState::new(window, cx));

        let subscriptions = vec![
            cx.subscribe(&search_query, |ctrl, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    ctrl.on_search_changed(cx);
                }
            }),
            cx.subscribe(&item_title, |ctrl, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    ctrl.mark_item_editor_touched(cx);
                }
            }),
            cx.subscribe(&item_body, |ctrl, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    ctrl.mark_item_editor_touched(cx);
                }
            }),
            cx.subscribe(&subject_name, |ctrl, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    ctrl.mark_subject_editor_touched(cx);
                }
            }),
            cx.subscribe(&contact_org, |ctrl, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    ctrl.mark_subject_editor_touched(cx);
                }
            }),
        ];

        Self {
            db_path,
            service,
            open_error,
            pending_inputs,
            sign_out_epoch: 1,
            query_epoch: 1,
            subjects_epoch: 1,
            detail_epoch: 1,
            history_epoch: 1,
            usage_epoch: 1,
            editor_epoch: 1,
            opening: false,
            subject_mutation_busy: false,
            tab: MemoryTab::SelfTab,
            is_narrow: false,
            narrow_pane_open: false,
            search_text: String::new(),
            show_muted: false,
            show_archived: false,
            matters: Vec::new(),
            contacts: Vec::new(),
            selected_matter_id: None,
            selected_contact_id: None,
            contact_scope_matter_id: None,
            load_state: MemoryLoadState::Idle,
            items: Vec::new(),
            has_more: false,
            loading_more: false,
            cleanup_pending: false,
            cleanup_retrying: false,
            page_banner: None,
            picker: MemoryPicker::None,
            detail: None,
            forget: None,
            editor: None,
            subject_editor: None,
            discard_target: None,
            editor_context_matter_id: None,
            list_header_focus: cx.focus_handle().tab_stop(true),
            forget_cancel_focus: cx.focus_handle().tab_stop(true),
            discard_keep_focus: cx.focus_handle().tab_stop(true),
            pending_restore_focus: None,
            search_query,
            item_title,
            item_body,
            subject_name,
            contact_org,
            open_task: None,
            subjects_task: None,
            items_task: None,
            detail_task: None,
            history_task: None,
            usage_task: None,
            conflict_task: None,
            mutation_task: None,
            subject_action_task: None,
            cleanup_task: None,
            _subscriptions: subscriptions,
        }
    }

    pub(in crate::app) const fn picker(&self) -> MemoryPicker {
        self.picker
    }

    pub(in crate::app) fn close_picker(&mut self, cx: &mut Context<'_, Self>) {
        if self.picker != MemoryPicker::None {
            self.picker = MemoryPicker::None;
            cx.notify();
        }
    }

    /// Returns a cloned service handle and whether opening the database failed.
    pub(in crate::app::personalization) fn service_and_open_error(
        &self,
    ) -> (Option<MemoryService>, bool) {
        (self.service.clone(), self.open_error.is_some())
    }

    /// Returns whether the active discard prompt targets the subject editor.
    pub(in crate::app::personalization) const fn discard_targets_subject(
        &self,
    ) -> bool {
        matches!(
            self.discard_target,
            Some(DiscardReturnTarget::SubjectEditor)
        )
    }

    pub(super) fn toggle_picker(
        &mut self,
        picker: MemoryPicker,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = if self.picker == picker {
            MemoryPicker::None
        } else {
            picker
        };
        cx.notify();
    }

    pub(super) fn update_measured_width(
        &mut self,
        width: f32,
        cx: &mut Context<'_, Self>,
    ) {
        if width <= 1.0 {
            return;
        }
        let next_narrow = width < NARROW_LAYOUT_BREAKPOINT;
        if self.is_narrow != next_narrow {
            self.is_narrow = next_narrow;
            cx.notify();
        }
    }

    pub(in crate::app::personalization) fn modal_restore_focus(
        &self,
    ) -> Option<FocusHandle> {
        self.pending_restore_focus.clone()
    }

    pub(in crate::app::personalization) fn clear_pending_restore_focus(
        &mut self,
    ) {
        self.pending_restore_focus = None;
    }

    pub(super) fn request_back(&mut self, cx: &mut Context<'_, Self>) {
        self.pause_background_reads(cx);
        cx.emit(LocalMemoryEvent::CloseManagementPage);
    }

    #[cfg(test)]
    pub(super) const fn service_for_test(&self) -> Option<&MemoryService> {
        self.service.as_ref()
    }

    /// Called whenever the user opens the Memory Management view.
    pub(in crate::app::personalization) fn on_page_opened(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.page_banner = None;
        self.picker = MemoryPicker::None;
        if self.opening {
            self.load_state = MemoryLoadState::Loading;
            cx.notify();
            return;
        }
        if let Some(err) = self.open_error {
            self.load_state = MemoryLoadState::Error(err);
            self.items.clear();
            cx.notify();
            return;
        }
        self.check_cleanup_status(cx);
        let resume = matches!(
            self.load_state,
            MemoryLoadState::Ready | MemoryLoadState::Refreshing
        );
        self.start_subject_reload(resume, cx);
    }

    /// Retries opening `memory.sqlite` if initial boot failed, or reloads the active scope.
    pub(super) fn retry_load(&mut self, cx: &mut Context<'_, Self>) {
        self.page_banner = None;
        if self.service.is_some() {
            self.open_error = None;
            self.check_cleanup_status(cx);
            self.reload_subjects_and_items(cx);
            return;
        }
        if self.opening || self.load_state == MemoryLoadState::Loading {
            return;
        }
        self.opening = true;
        self.open_error = None;
        self.load_state = MemoryLoadState::Loading;
        let db_path = self.db_path.clone();
        let sign_out_epoch = self.sign_out_epoch;
        let job = cx
            .background_executor()
            .spawn(async move { MemoryService::open(&db_path) });
        self.open_task = Some(cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                ctrl.opening = false;
                match result {
                    Ok(svc) => {
                        ctrl.service = Some(svc);
                        ctrl.open_error = None;
                        ctrl.check_cleanup_status(cx);
                        ctrl.reload_subjects_and_items(cx);
                    }
                    Err(err) => {
                        let kind = MemoryLoadErrorKind::from_error(&err);
                        ctrl.open_error = Some(kind);
                        ctrl.load_state = MemoryLoadState::Error(kind);
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn select_tab(
        &mut self,
        tab: MemoryTab,
        cx: &mut Context<'_, Self>,
    ) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        self.narrow_pane_open = false;
        self.picker = MemoryPicker::None;
        self.page_banner = None;
        self.clear_search_input(cx);
        self.invalidate_and_reload_items(cx);
    }

    pub(super) fn on_search_changed(&mut self, cx: &mut Context<'_, Self>) {
        let next = self.search_query.read(cx).value().to_string();
        if self.search_text == next {
            return;
        }
        self.search_text = next;
        self.invalidate_and_reload_items(cx);
    }

    pub(super) fn clear_filters(&mut self, cx: &mut Context<'_, Self>) {
        self.clear_search_input(cx);
        self.invalidate_and_reload_items(cx);
    }

    fn clear_search_input(&mut self, cx: &mut Context<'_, Self>) {
        if !self.search_text.is_empty() {
            self.search_text.clear();
        }
        self.pending_inputs.set_input(&self.search_query, "", cx);
    }

    pub(super) fn set_show_muted(
        &mut self,
        show: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.show_muted == show {
            return;
        }
        self.show_muted = show;
        self.invalidate_and_reload_items(cx);
    }

    pub(super) fn set_show_archived(
        &mut self,
        show: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.show_archived == show {
            return;
        }
        self.show_archived = show;
        self.picker = MemoryPicker::None;
        if !show {
            if self.selected_matter().is_some_and(|s| s.archived) {
                self.selected_matter_id = None;
                self.narrow_pane_open = false;
            }
            if self.selected_contact().is_some_and(|s| s.archived) {
                self.selected_contact_id = None;
                self.narrow_pane_open = false;
            }
        }
        self.reload_subjects_and_items(cx);
    }

    pub(super) fn select_matter(
        &mut self,
        matter_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let changed = self.selected_matter_id.as_deref() != Some(&matter_id);
        self.selected_matter_id = Some(matter_id);
        self.narrow_pane_open = true;
        self.picker = MemoryPicker::None;
        self.page_banner = None;
        if changed {
            self.invalidate_and_reload_items(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn select_contact(
        &mut self,
        contact_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let changed = self.selected_contact_id.as_deref() != Some(&contact_id)
            || self.contact_scope_matter_id.is_some();
        self.selected_contact_id = Some(contact_id);
        self.contact_scope_matter_id = None;
        self.narrow_pane_open = true;
        self.picker = MemoryPicker::None;
        self.page_banner = None;
        if changed {
            self.invalidate_and_reload_items(cx);
        } else {
            cx.notify();
        }
    }

    pub(super) fn set_contact_scope_matter(
        &mut self,
        matter_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = MemoryPicker::None;
        if self.contact_scope_matter_id == matter_id {
            cx.notify();
            return;
        }
        self.contact_scope_matter_id = matter_id;
        self.invalidate_and_reload_items(cx);
    }

    pub(super) fn leave_narrow_pane(&mut self, cx: &mut Context<'_, Self>) {
        if self.narrow_pane_open {
            self.narrow_pane_open = false;
            self.picker = MemoryPicker::None;
            cx.notify();
        }
    }

    #[must_use]
    pub(super) fn active_matters(&self) -> Vec<&MemorySubject> {
        self.matters.iter().filter(|s| !s.archived).collect()
    }

    #[must_use]
    pub(super) fn archived_matters(&self) -> Vec<&MemorySubject> {
        self.matters.iter().filter(|s| s.archived).collect()
    }

    #[must_use]
    pub(super) fn active_contacts(&self) -> Vec<&MemorySubject> {
        self.contacts.iter().filter(|s| !s.archived).collect()
    }

    #[must_use]
    pub(super) fn archived_contacts(&self) -> Vec<&MemorySubject> {
        self.contacts.iter().filter(|s| s.archived).collect()
    }

    #[must_use]
    pub(super) fn selected_matter(&self) -> Option<&MemorySubject> {
        let id = self.selected_matter_id.as_deref()?;
        self.matters.iter().find(|s| s.id == id)
    }

    #[must_use]
    pub(super) fn selected_contact(&self) -> Option<&MemorySubject> {
        let id = self.selected_contact_id.as_deref()?;
        self.contacts.iter().find(|s| s.id == id)
    }

    #[must_use]
    pub(super) fn active_scope(&self) -> Option<ManageScope> {
        match self.tab {
            MemoryTab::SelfTab => Some(ManageScope::SelfGlobal),
            MemoryTab::Matters => {
                self.selected_matter().map(|m| ManageScope::Matter {
                    matter_id: m.id.clone(),
                })
            }
            MemoryTab::Contacts => {
                let contact = self.selected_contact()?;
                match self.contact_scope_matter_id.as_ref() {
                    Some(mid) => Some(ManageScope::ContactInMatter {
                        contact_id: contact.id.clone(),
                        matter_id: mid.clone(),
                    }),
                    None => Some(ManageScope::ContactGlobal {
                        contact_id: contact.id.clone(),
                    }),
                }
            }
        }
    }

    #[must_use]
    pub(super) fn active_scope_subject_archived(&self) -> bool {
        match self.tab {
            MemoryTab::SelfTab => false,
            MemoryTab::Matters => {
                self.selected_matter().is_some_and(|s| s.archived)
            }
            MemoryTab::Contacts => {
                self.selected_contact().is_some_and(|s| s.archived)
            }
        }
    }

    pub(super) fn reload_subjects_in_background(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let include_archived = self.show_archived;
        self.subjects_epoch = self.subjects_epoch.wrapping_add(1);
        let req_subjects_epoch = self.subjects_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.subjects_task = Some(cx.spawn(async move |weak, cx| {
            let matters_res = await_memory_op(
                cx,
                svc.list_subjects(SubjectKind::Matter, include_archived),
            )
            .await;
            let contacts_res = await_memory_op(
                cx,
                svc.list_subjects(SubjectKind::Contact, include_archived),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.subjects_epoch != req_subjects_epoch
                {
                    return;
                }
                if let (Ok(matters), Ok(contacts)) = (matters_res, contacts_res)
                {
                    ctrl.matters = matters;
                    ctrl.contacts = contacts;
                    ctrl.reconcile_subject_selections();
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn reload_subjects_and_items(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.start_subject_reload(false, cx);
    }

    fn start_subject_reload(
        &mut self,
        resume: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            self.load_state = MemoryLoadState::Error(
                self.open_error.unwrap_or(MemoryLoadErrorKind::Generic),
            );
            cx.notify();
            return;
        };
        let include_archived = self.show_archived;
        self.subjects_epoch = self.subjects_epoch.wrapping_add(1);
        let req_subjects_epoch = self.subjects_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.load_state = if resume {
            MemoryLoadState::Refreshing
        } else {
            MemoryLoadState::Loading
        };

        self.subjects_task = Some(cx.spawn(async move |weak, cx| {
            let matters_res = await_memory_op(
                cx,
                svc.list_subjects(SubjectKind::Matter, include_archived),
            )
            .await;
            let contacts_res = await_memory_op(
                cx,
                svc.list_subjects(SubjectKind::Contact, include_archived),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.subjects_epoch != req_subjects_epoch
                {
                    return;
                }
                match (matters_res, contacts_res) {
                    (Ok(matters), Ok(contacts)) => {
                        let previous = ctrl.active_scope();
                        ctrl.matters = matters;
                        ctrl.contacts = contacts;
                        ctrl.reconcile_subject_selections();
                        // Never show one subject's items under a different heading.
                        let keep_list = ctrl.load_state
                            == MemoryLoadState::Refreshing
                            && previous == ctrl.active_scope();
                        ctrl.reload_items_with_retry(0, keep_list, cx);
                    }
                    (Err(err), _) | (_, Err(err)) => {
                        ctrl.load_state = MemoryLoadState::Error(
                            MemoryLoadErrorKind::from_error(&err),
                        );
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    fn reconcile_subject_selections(&mut self) {
        if self.selected_matter_id.as_ref().is_none_or(|id| {
            !self.matters.iter().any(|subject| &subject.id == id)
        }) {
            self.selected_matter_id = self
                .matters
                .iter()
                .find(|s| !s.archived)
                .or_else(|| self.matters.first())
                .map(|s| s.id.clone());
            if self.selected_matter_id.is_none() {
                self.narrow_pane_open = false;
            }
        }
        if self.selected_contact_id.as_ref().is_none_or(|id| {
            !self.contacts.iter().any(|subject| &subject.id == id)
        }) {
            self.selected_contact_id = self
                .contacts
                .iter()
                .find(|s| !s.archived)
                .or_else(|| self.contacts.first())
                .map(|s| s.id.clone());
            self.contact_scope_matter_id = None;
            if self.selected_contact_id.is_none() {
                self.narrow_pane_open = false;
            }
        }
        if let Some(mid) = self.contact_scope_matter_id.as_ref()
            && !self.matters.iter().any(|m| !m.archived && &m.id == mid)
        {
            self.contact_scope_matter_id = None;
        }
    }

    pub(super) fn invalidate_and_reload_items(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.reload_items_with_retry(0, false, cx);
    }

    fn reload_items_with_retry(
        &mut self,
        retry_count: u8,
        keep_list: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            self.load_state = MemoryLoadState::Error(
                self.open_error.unwrap_or(MemoryLoadErrorKind::Generic),
            );
            self.items.clear();
            cx.notify();
            return;
        };
        let generation = if retry_count == 0 {
            self.query_epoch = self.query_epoch.wrapping_add(1);
            svc.invalidate_queries()
        } else {
            svc.current_query_generation()
        };
        let req_query_epoch = self.query_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.loading_more = false;

        let Some(scope) = self.active_scope() else {
            self.items_task = None;
            self.items.clear();
            self.has_more = false;
            self.load_state = MemoryLoadState::Ready;
            cx.notify();
            return;
        };
        let include_archived =
            self.show_archived && self.active_scope_subject_archived();
        let query = ManageItemQuery {
            scope: scope.clone(),
            search_query: self.search_text.clone(),
            include_muted: self.show_muted,
            include_archived,
            page: PageRequest {
                limit: DEFAULT_PAGE_LIMIT,
                offset: 0,
            },
        };
        self.load_state = if keep_list {
            MemoryLoadState::Refreshing
        } else {
            MemoryLoadState::Loading
        };

        self.items_task = Some(cx.spawn(async move |weak, cx| {
            let result =
                await_memory_op(cx, svc.list_manage_items(query, generation))
                    .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.query_epoch != req_query_epoch
                    || ctrl.active_scope().as_ref() != Some(&scope)
                {
                    return;
                }
                match result {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        ctrl.items = value.items;
                        ctrl.has_more = value.has_more;
                        ctrl.load_state = MemoryLoadState::Ready;
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if retry_count == 0 {
                            ctrl.reload_items_with_retry(1, keep_list, cx);
                        } else {
                            ctrl.load_state = MemoryLoadState::Error(
                                MemoryLoadErrorKind::Generic,
                            );
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        ctrl.load_state = MemoryLoadState::Error(
                            MemoryLoadErrorKind::from_error(&err),
                        );
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn load_more_items(&mut self, cx: &mut Context<'_, Self>) {
        if self.loading_more
            || !self.has_more
            || self.load_state != MemoryLoadState::Ready
        {
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        let Some(scope) = self.active_scope() else {
            return;
        };
        let generation = svc.current_query_generation();
        let req_query_epoch = self.query_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        let offset = self.items.len();
        let include_archived =
            self.show_archived && self.active_scope_subject_archived();
        let query = ManageItemQuery {
            scope: scope.clone(),
            search_query: self.search_text.clone(),
            include_muted: self.show_muted,
            include_archived,
            page: PageRequest {
                limit: DEFAULT_PAGE_LIMIT,
                offset,
            },
        };
        self.loading_more = true;
        self.items_task = Some(cx.spawn(async move |weak, cx| {
            let result =
                await_memory_op(cx, svc.list_manage_items(query, generation))
                    .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.query_epoch != req_query_epoch
                    || ctrl.active_scope().as_ref() != Some(&scope)
                {
                    return;
                }
                ctrl.loading_more = false;
                match result {
                    Ok(ScopedReadOutcome::Fresh { value, .. }) => {
                        ctrl.items.extend(value.items);
                        ctrl.has_more = value.has_more;
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        ctrl.invalidate_and_reload_items(cx);
                    }
                    Err(err) => {
                        ctrl.page_banner = Some(MemoryPageBanner::Error(
                            MemoryLoadErrorKind::from_error(&err).message_key(),
                        ));
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn dismiss_page_banner(&mut self, cx: &mut Context<'_, Self>) {
        if self.page_banner.take().is_some() {
            cx.notify();
        }
    }
}
