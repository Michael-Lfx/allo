//! Item editor, subject editor, conflict resolution, and unsaved-draft discard
//! transitions for [`LocalMemoryController`].

use flowy_agent::{AgentHandle, VerifiedDirectUserMessage};
use flowy_memory::{
    CreateItemInput, ManageScope, MemoryCategory, MemoryError, MemoryItem,
    SELF_SUBJECT_ID, ScopedReadOutcome, SubjectKind, UpdateItemInput,
};
use gpui::Context;

use super::controller::{LocalMemoryController, LocalMemoryEvent};
use super::detail_actions::await_memory_op;
use super::state::{
    ConflictLatestState, ConflictResolutionState, DiscardReturnTarget,
    EditorChatSource, HistoryLoadState, MemoryEditorMode, MemoryEditorState,
    MemoryEditorTargetKind, MemoryFormError, MemoryLoadState, MemoryPicker,
    MemoryTab, validate_item_draft,
};
use crate::app::state::ActiveDialog;

impl LocalMemoryController {
    pub(super) fn open_add_item_editor(&mut self, cx: &mut Context<'_, Self>) {
        self.picker = MemoryPicker::None;
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        self.conflict_task = None;
        let (target_kind, subject_id, matter_id, context_matter_id) =
            match self.tab {
                MemoryTab::SelfTab => {
                    (MemoryEditorTargetKind::SelfSubject, None, None, None)
                }
                MemoryTab::Matters => {
                    let active_matter = self
                        .selected_matter()
                        .filter(|m| !m.archived)
                        .or_else(|| self.matters.iter().find(|m| !m.archived))
                        .map(|m| m.id.clone());
                    (
                        MemoryEditorTargetKind::Matter,
                        active_matter.clone(),
                        active_matter.clone(),
                        active_matter,
                    )
                }
                MemoryTab::Contacts => {
                    let active_contact = self
                        .selected_contact()
                        .filter(|c| !c.archived)
                        .or_else(|| self.contacts.iter().find(|c| !c.archived))
                        .map(|c| c.id.clone());
                    let active_scope_matter = self
                        .contact_scope_matter_id
                        .as_ref()
                        .filter(|mid| {
                            self.matters
                                .iter()
                                .any(|m| !m.archived && &m.id == *mid)
                        })
                        .cloned();
                    (
                        MemoryEditorTargetKind::Contact,
                        active_contact,
                        active_scope_matter.clone(),
                        active_scope_matter,
                    )
                }
            };
        let default_category = match self.tab {
            MemoryTab::SelfTab => MemoryCategory::Preference,
            MemoryTab::Matters | MemoryTab::Contacts => MemoryCategory::Fact,
        };
        self.editor_context_matter_id = context_matter_id;
        self.pending_inputs.set_input(&self.item_title, "", cx);
        self.pending_inputs.set_textarea(&self.item_body, "", cx);
        self.editor = Some(MemoryEditorState {
            mode: MemoryEditorMode::Create,
            target_kind,
            subject_id: subject_id.clone(),
            matter_id: matter_id.clone(),
            category: default_category,
            global_contact_confirmed: false,
            chat_source: None,
            verifying_scope: false,
            initial_title: String::new(),
            initial_body: String::new(),
            initial_category: default_category,
            initial_target_kind: target_kind,
            initial_subject_id: subject_id,
            initial_matter_id: matter_id,
            inputs_touched: false,
            saving: false,
            error: None,
            conflict: None,
        });
        cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryEditor));
        cx.notify();
    }

    /// Opens the reused Create Memory modal from a chat user bubble.
    ///
    /// When `source` is `None` (unverified message, restarted history, Worker, card,
    /// quote/token/attachment, or collapsed whitespace), opens a blank manual form
    /// with no prefilled text or source excerpt toggle.
    pub(in crate::app::personalization) fn open_from_chat_message(
        &mut self,
        agent: AgentHandle,
        source: Option<VerifiedDirectUserMessage>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.editor.as_ref().is_some_and(|e| e.saving) {
            return;
        }
        self.reload_subjects_in_background(cx);
        let Some(verified) = source else {
            self.open_add_item_editor(cx);
            return;
        };
        self.picker = MemoryPicker::None;
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        let req_editor_epoch = self.editor_epoch;
        let sign_out_epoch = self.sign_out_epoch;
        self.conflict_task = None;

        let bound_matter_id = verified.bound_matter_id.clone();
        let (target_kind, subject_id, matter_id, default_category) =
            if let Some(ref mid) = bound_matter_id {
                (
                    MemoryEditorTargetKind::Matter,
                    Some(mid.clone()),
                    Some(mid.clone()),
                    MemoryCategory::Fact,
                )
            } else {
                (
                    MemoryEditorTargetKind::SelfSubject,
                    None,
                    None,
                    MemoryCategory::Preference,
                )
            };
        let verifying_scope =
            bound_matter_id.is_some() && self.service.is_some();
        let raw_text = verified.raw_text;
        let chat_source = EditorChatSource {
            agent,
            session_id: verified.session_id,
            message_id: verified.message_id,
            raw_text: raw_text.clone(),
            sha256: verified.sha256,
            service_epoch: verified.service_epoch,
            bound_matter_id: bound_matter_id.clone(),
            keep_source_excerpt: false,
            source_matter_unavailable: false,
        };
        let initial_error = if self.service.is_none() {
            Some(MemoryFormError::SaveFailed)
        } else {
            None
        };
        self.editor_context_matter_id.clone_from(&bound_matter_id);
        self.pending_inputs.set_input(&self.item_title, "", cx);
        self.pending_inputs
            .set_textarea(&self.item_body, raw_text.clone(), cx);
        self.editor = Some(MemoryEditorState {
            mode: MemoryEditorMode::Create,
            target_kind,
            subject_id: subject_id.clone(),
            matter_id: matter_id.clone(),
            category: default_category,
            global_contact_confirmed: false,
            chat_source: Some(chat_source),
            verifying_scope,
            initial_title: String::new(),
            initial_body: raw_text,
            initial_category: default_category,
            initial_target_kind: target_kind,
            initial_subject_id: subject_id,
            initial_matter_id: matter_id,
            inputs_touched: false,
            saving: false,
            error: initial_error,
            conflict: None,
        });
        if let (Some(mid), Some(svc)) = (bound_matter_id, self.service.clone())
        {
            self.conflict_task = Some(cx.spawn(async move |weak, cx| {
                let res =
                    await_memory_op(cx, svc.verify_active_matter(mid.clone()))
                        .await;
                let _ = weak.update(cx, |ctrl, cx| {
                    if ctrl.sign_out_epoch != sign_out_epoch
                        || ctrl.editor_epoch != req_editor_epoch
                    {
                        return;
                    }
                    let Some(ed) = ctrl.editor.as_mut() else {
                        return;
                    };
                    ed.verifying_scope = false;
                    if let Ok(Some(subject)) = res {
                        if !ctrl.matters.iter().any(|m| m.id == subject.id) {
                            ctrl.matters.push(subject);
                        }
                    } else {
                        if let Some(src) = ed.chat_source.as_mut() {
                            src.source_matter_unavailable = true;
                        }
                        ed.error =
                            Some(MemoryFormError::SourceMatterUnavailable);
                    }
                    cx.notify();
                });
            }));
        }
        cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryEditor));
        cx.notify();
    }

    pub(super) fn set_editor_keep_source_excerpt(
        &mut self,
        keep: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(src) = editor.chat_source.as_mut() else {
            return;
        };
        if keep && let Err(err) = src.check_excerpt_eligible() {
            src.keep_source_excerpt = false;
            editor.error = Some(err);
            cx.notify();
            return;
        }
        if src.keep_source_excerpt != keep {
            src.keep_source_excerpt = keep;
            if matches!(
                editor.error,
                Some(
                    MemoryFormError::ExcerptTooLong
                        | MemoryFormError::NulForbidden
                        | MemoryFormError::BodyEmpty
                )
            ) {
                editor.error = None;
            }
            cx.notify();
        }
    }

    pub(super) fn open_edit_item_from_detail(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(detail) = self.detail.as_ref() else {
            return;
        };
        if detail.subject_archived {
            return;
        }
        let Some(item) = detail.item.clone() else {
            return;
        };
        let scope = detail.scope.clone();
        self.open_edit_item(scope, item, cx);
    }

    fn open_edit_item(
        &mut self,
        scope: ManageScope,
        item: MemoryItem,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = MemoryPicker::None;
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        self.conflict_task = None;
        let target_kind = match item.subject_kind {
            SubjectKind::SelfSubject => MemoryEditorTargetKind::SelfSubject,
            SubjectKind::Matter => MemoryEditorTargetKind::Matter,
            SubjectKind::Contact => MemoryEditorTargetKind::Contact,
        };
        self.pending_inputs
            .set_input(&self.item_title, item.title.clone(), cx);
        self.pending_inputs.set_textarea(
            &self.item_body,
            item.body.clone(),
            cx,
        );
        self.editor = Some(MemoryEditorState {
            mode: MemoryEditorMode::Edit {
                item_id: item.id,
                scope,
                expected_rev: item.row_rev,
                subject_kind: item.subject_kind,
                subject_name: item.subject_name,
                matter_id: item.matter_id.clone(),
            },
            target_kind,
            subject_id: Some(item.subject_id.clone()),
            matter_id: item.matter_id.clone(),
            category: item.category,
            global_contact_confirmed: true,
            chat_source: None,
            verifying_scope: false,
            initial_title: item.title,
            initial_body: item.body,
            initial_category: item.category,
            initial_target_kind: target_kind,
            initial_subject_id: Some(item.subject_id),
            initial_matter_id: item.matter_id,
            inputs_touched: false,
            saving: false,
            error: None,
            conflict: None,
        });
        cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryEditor));
        cx.notify();
    }

    pub(super) fn set_editor_target_kind(
        &mut self,
        kind: MemoryEditorTargetKind,
        cx: &mut Context<'_, Self>,
    ) {
        let default_matter =
            self.editor_context_matter_id.clone().or_else(|| {
                self.matters
                    .iter()
                    .find(|m| !m.archived)
                    .map(|m| m.id.clone())
            });
        let default_contact = self
            .contacts
            .iter()
            .find(|c| !c.archived)
            .map(|c| c.id.clone());
        let context_matter = self.editor_context_matter_id.clone();

        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if !matches!(editor.mode, MemoryEditorMode::Create)
            || editor.target_kind == kind
        {
            return;
        }
        if let Some(src) = editor.chat_source.as_ref() {
            let allowed = matches!(
                (&src.bound_matter_id, kind),
                (
                    Some(_),
                    MemoryEditorTargetKind::Matter
                        | MemoryEditorTargetKind::Contact,
                ) | (
                    None,
                    MemoryEditorTargetKind::SelfSubject
                        | MemoryEditorTargetKind::Contact,
                )
            );
            if !allowed {
                return;
            }
        }
        self.picker = MemoryPicker::None;
        editor.target_kind = kind;
        editor.error = None;
        match kind {
            MemoryEditorTargetKind::SelfSubject => {
                editor.subject_id = None;
                editor.matter_id = None;
                editor.global_contact_confirmed = false;
            }
            MemoryEditorTargetKind::Matter => {
                let locked = editor
                    .chat_source
                    .as_ref()
                    .and_then(|s| s.bound_matter_id.clone())
                    .or(default_matter);
                editor.subject_id.clone_from(&locked);
                editor.matter_id = locked;
                editor.global_contact_confirmed = false;
            }
            MemoryEditorTargetKind::Contact => {
                editor.subject_id = default_contact;
                // Adding a contact memory from a bound chat or while viewing a matter locks/defaults to that matter.
                editor.matter_id = match editor.chat_source.as_ref() {
                    Some(src) => src.bound_matter_id.clone(),
                    None => context_matter,
                };
                editor.global_contact_confirmed = false;
            }
        }
        cx.notify();
    }

    pub(super) fn set_editor_subject(
        &mut self,
        subject_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = MemoryPicker::None;
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if !matches!(editor.mode, MemoryEditorMode::Create) {
            return;
        }
        if editor.target_kind == MemoryEditorTargetKind::Matter
            && editor.chat_source.is_some()
        {
            return;
        }
        editor.subject_id = Some(subject_id.clone());
        if editor.target_kind == MemoryEditorTargetKind::Matter {
            editor.matter_id = Some(subject_id);
        }
        editor.error = None;
        cx.notify();
    }

    pub(super) fn set_editor_contact_matter_scope(
        &mut self,
        matter_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = MemoryPicker::None;
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if !matches!(editor.mode, MemoryEditorMode::Create)
            || editor.target_kind != MemoryEditorTargetKind::Contact
            || editor.chat_source.is_some()
        {
            return;
        }
        if editor.matter_id != matter_id {
            editor.matter_id = matter_id;
            editor.global_contact_confirmed = false;
        }
        editor.error = None;
        cx.notify();
    }

    pub(super) fn set_editor_category(
        &mut self,
        category: MemoryCategory,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.category != category {
            editor.category = category;
            editor.error = None;
            cx.notify();
        }
    }

    pub(super) fn set_editor_global_contact_confirmed(
        &mut self,
        confirmed: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        editor.global_contact_confirmed = confirmed;
        if confirmed
            && editor.error == Some(MemoryFormError::GlobalConfirmRequired)
        {
            editor.error = None;
        }
        cx.notify();
    }

    pub(super) fn mark_item_editor_touched(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(editor) = self.editor.as_mut() {
            editor.inputs_touched = true;
            if editor.error.is_some() {
                editor.error = None;
            }
            cx.notify();
        }
    }

    pub(super) fn is_item_editor_dirty(&self, cx: &Context<'_, Self>) -> bool {
        let Some(editor) = self.editor.as_ref() else {
            return false;
        };
        let meta_changed = editor.category != editor.initial_category
            || editor.target_kind != editor.initial_target_kind
            || editor.subject_id != editor.initial_subject_id
            || editor.matter_id != editor.initial_matter_id
            || editor
                .chat_source
                .as_ref()
                .is_some_and(|s| s.keep_source_excerpt);
        if meta_changed {
            return true;
        }
        if !editor.inputs_touched {
            return false;
        }
        let title = self.item_title.read(cx).value();
        let body = self.item_body.read(cx).value();
        title.as_str() != editor.initial_title
            || body.as_str() != editor.initial_body
    }

    pub(super) fn submit_item_editor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(svc) = self.service.clone() else {
            if let Some(editor) = self.editor.as_mut() {
                editor.error = Some(MemoryFormError::SaveFailed);
                cx.notify();
            }
            return;
        };
        let title_raw = self.item_title.read(cx).value().to_string();
        let body_raw = self.item_body.read(cx).value().to_string();
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        if editor.saving || editor.verifying_scope {
            return;
        }
        if editor
            .chat_source
            .as_ref()
            .is_some_and(|src| src.source_matter_unavailable)
        {
            return;
        }
        let (title, body) = match validate_item_draft(&title_raw, &body_raw) {
            Ok(valid) => valid,
            Err(err) => {
                editor.error = Some(err);
                cx.notify();
                return;
            }
        };
        let category = editor.category;
        let sign_out_epoch = self.sign_out_epoch;
        let req_editor_epoch = self.editor_epoch;

        match editor.mode.clone() {
            MemoryEditorMode::Create => {
                let mut source_excerpt: Option<String> = None;
                let has_chat_source = editor.chat_source.is_some();
                let has_bound_matter = editor
                    .chat_source
                    .as_ref()
                    .is_some_and(|src| src.bound_matter_id.is_some());
                let target_kind_for_err = editor.target_kind;
                if let Some(src) = editor.chat_source.clone() {
                    if src.agent.service_epoch() != src.service_epoch {
                        // Identity or service route changed: discard stale form immediately.
                        self.close_item_editor_immediately(cx);
                        return;
                    }
                    let context_ok = src.agent.active_session_id().as_deref()
                        == Some(src.session_id.as_str())
                        && src
                            .agent
                            .verify_direct_user_message(
                                &src.session_id,
                                &src.message_id,
                            )
                            .is_some_and(|fresh| {
                                fresh.bound_matter_id == src.bound_matter_id
                                    && fresh.sha256 == src.sha256
                                    && fresh.service_epoch == src.service_epoch
                                    && fresh.raw_text == src.raw_text
                            });
                    if !context_ok {
                        if let Some(ed) = self.editor.as_mut() {
                            ed.error =
                                Some(MemoryFormError::SourceContextChanged);
                        }
                        cx.notify();
                        return;
                    }
                    if src.keep_source_excerpt {
                        if let Err(err) = src.check_excerpt_eligible() {
                            if let Some(ed) = self.editor.as_mut() {
                                ed.error = Some(err);
                            }
                            cx.notify();
                            return;
                        }
                        source_excerpt = Some(src.raw_text);
                    }
                }
                let Some(editor) = self.editor.as_mut() else {
                    return;
                };
                let (subject_id, matter_id) = match editor.target_kind {
                    MemoryEditorTargetKind::SelfSubject => {
                        (SELF_SUBJECT_ID.to_owned(), None)
                    }
                    MemoryEditorTargetKind::Matter => {
                        let Some(mid) = editor.subject_id.clone() else {
                            editor.error =
                                Some(MemoryFormError::SubjectRequired);
                            cx.notify();
                            return;
                        };
                        (mid.clone(), Some(mid))
                    }
                    MemoryEditorTargetKind::Contact => {
                        let Some(cid) = editor.subject_id.clone() else {
                            editor.error =
                                Some(MemoryFormError::SubjectRequired);
                            cx.notify();
                            return;
                        };
                        if editor.matter_id.is_none()
                            && !editor.global_contact_confirmed
                        {
                            editor.error =
                                Some(MemoryFormError::GlobalConfirmRequired);
                            cx.notify();
                            return;
                        }
                        (cid, editor.matter_id.clone())
                    }
                };
                if let Some(src) = editor.chat_source.as_ref() {
                    let scope_matches = match &src.bound_matter_id {
                        Some(bound) => {
                            matter_id.as_deref() == Some(bound.as_str())
                        }
                        None => matter_id.is_none(),
                    };
                    if !scope_matches {
                        editor.error =
                            Some(MemoryFormError::SourceContextChanged);
                        cx.notify();
                        return;
                    }
                }
                editor.saving = true;
                editor.error = None;
                let input = CreateItemInput {
                    subject_id,
                    matter_id,
                    category,
                    title,
                    body,
                };
                self.mutation_task = Some(cx.spawn(async move |weak, cx| {
                    let result = await_memory_op(
                        cx,
                        svc.create_item_with_excerpt(input, source_excerpt),
                    )
                    .await;
                    let _ = weak.update(cx, |ctrl, cx| {
                        if ctrl.sign_out_epoch != sign_out_epoch
                            || ctrl.editor_epoch != req_editor_epoch
                        {
                            return;
                        }
                        match result {
                            Ok(_) => {
                                ctrl.editor = None;
                                ctrl.discard_target = None;
                                ctrl.picker = MemoryPicker::None;
                                ctrl.editor_epoch =
                                    ctrl.editor_epoch.wrapping_add(1);
                                cx.emit(LocalMemoryEvent::CloseDialog);
                                if ctrl.load_state == MemoryLoadState::Ready {
                                    ctrl.invalidate_and_reload_items(cx);
                                }
                            }
                            Err(MemoryError::InvalidScope { reason })
                                if has_chat_source
                                    && has_bound_matter
                                    && (target_kind_for_err
                                        == MemoryEditorTargetKind::Matter
                                        || reason.contains("matter")) =>
                            {
                                if let Some(ed) = ctrl.editor.as_mut() {
                                    ed.saving = false;
                                    if let Some(src) = ed.chat_source.as_mut() {
                                        src.source_matter_unavailable = true;
                                    }
                                    ed.error = Some(
                                        MemoryFormError::SourceMatterUnavailable,
                                    );
                                }
                                cx.notify();
                            }
                            Err(_) => {
                                if let Some(ed) = ctrl.editor.as_mut() {
                                    ed.saving = false;
                                    ed.error =
                                        Some(MemoryFormError::SaveFailed);
                                }
                                cx.notify();
                            }
                        }
                    });
                }));
            }
            MemoryEditorMode::Edit {
                item_id,
                scope,
                expected_rev,
                ..
            } => {
                editor.saving = true;
                editor.error = None;
                editor.conflict = None;
                let req_editor_epoch = self.editor_epoch;
                self.conflict_task = None;
                let input = UpdateItemInput {
                    scope: scope.clone(),
                    item_id: item_id.clone(),
                    expected_rev,
                    category,
                    title,
                    body,
                };
                self.mutation_task = Some(cx.spawn(async move |weak, cx| {
                    let result =
                        await_memory_op(cx, svc.update_item(input)).await;
                    let _ = weak.update(cx, |ctrl, cx| {
                        if ctrl.sign_out_epoch != sign_out_epoch
                            || ctrl.editor_epoch != req_editor_epoch
                        {
                            return;
                        }
                        match result {
                            Ok(updated) => {
                                ctrl.editor = None;
                                ctrl.discard_target = None;
                                ctrl.picker = MemoryPicker::None;
                                ctrl.conflict_task = None;
                                ctrl.editor_epoch =
                                    ctrl.editor_epoch.wrapping_add(1);
                                if let Some(detail) = ctrl.detail.as_mut()
                                    && detail.item_id == updated.id
                                {
                                    detail.item = Some(updated);
                                    detail.not_found = false;
                                    detail.error = None;
                                    detail.history =
                                        HistoryLoadState::Collapsed;
                                }
                                if ctrl.detail.is_some() {
                                    cx.emit(LocalMemoryEvent::OpenDialog(
                                        ActiveDialog::MemoryDetail,
                                    ));
                                } else {
                                    cx.emit(LocalMemoryEvent::CloseDialog);
                                }
                                ctrl.invalidate_and_reload_items(cx);
                            }
                            Err(MemoryError::Conflict {
                                expected_rev,
                                current_rev,
                            }) => {
                                // Preserve the user's draft intact while loading latest value.
                                if let Some(ed) = ctrl.editor.as_mut() {
                                    ed.saving = false;
                                    ed.conflict =
                                        Some(ConflictResolutionState {
                                            expected_rev,
                                            current_rev,
                                            latest:
                                                ConflictLatestState::Loading,
                                        });
                                }
                                ctrl.invalidate_and_reload_items(cx);
                                ctrl.fetch_conflict_latest(
                                    scope,
                                    item_id,
                                    req_editor_epoch,
                                    0,
                                    cx,
                                );
                            }
                            Err(MemoryError::NotFound) => {
                                if let Some(ed) = ctrl.editor.as_mut() {
                                    ed.saving = false;
                                    ed.conflict =
                                        Some(ConflictResolutionState {
                                            expected_rev,
                                            current_rev: expected_rev,
                                            latest:
                                                ConflictLatestState::Deleted,
                                        });
                                }
                                if let Some(detail) = ctrl.detail.as_mut()
                                    && detail.item_id == item_id
                                {
                                    detail.item = None;
                                    detail.source_excerpt = None;
                                    detail.not_found = true;
                                    detail.history =
                                        HistoryLoadState::Collapsed;
                                }
                                ctrl.invalidate_and_reload_items(cx);
                            }
                            Err(_) => {
                                if let Some(ed) = ctrl.editor.as_mut() {
                                    ed.saving = false;
                                    ed.error =
                                        Some(MemoryFormError::SaveFailed);
                                }
                                cx.notify();
                            }
                        }
                    });
                }));
            }
        }
        cx.notify();
    }

    pub(super) fn retry_conflict_latest(&mut self, cx: &mut Context<'_, Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let MemoryEditorMode::Edit { scope, item_id, .. } = &editor.mode else {
            return;
        };
        let Some(conflict) = editor.conflict.as_mut() else {
            return;
        };
        if conflict.latest != ConflictLatestState::Error {
            return;
        }
        conflict.latest = ConflictLatestState::Loading;
        let scope = scope.clone();
        let item_id = item_id.clone();
        let req_editor_epoch = self.editor_epoch;
        self.fetch_conflict_latest(scope, item_id, req_editor_epoch, 0, cx);
        cx.notify();
    }

    fn fetch_conflict_latest(
        &mut self,
        scope: ManageScope,
        item_id: String,
        req_editor_epoch: u64,
        retry_count: u8,
        cx: &Context<'_, Self>,
    ) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let generation = svc.current_query_generation();
        let sign_out_epoch = self.sign_out_epoch;
        let scope_for_retry = scope.clone();
        let item_id_for_match = item_id.clone();
        self.conflict_task = Some(cx.spawn(async move |weak, cx| {
            let result = await_memory_op(
                cx,
                svc.get_manage_item(scope, item_id, false, generation),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch
                    || ctrl.editor_epoch != req_editor_epoch
                {
                    return;
                }
                let matches_editor = ctrl.editor.as_ref().is_some_and(|ed| {
                    matches!(
                        &ed.mode,
                        MemoryEditorMode::Edit { item_id, .. }
                            if item_id == &item_id_for_match
                    )
                });
                if !matches_editor {
                    return;
                }
                match result {
                    Ok(ScopedReadOutcome::Fresh {
                        value: Some(latest),
                        ..
                    }) => {
                        if let Some(detail) = ctrl.detail.as_mut()
                            && detail.item_id == latest.id
                        {
                            detail.item = Some(latest.clone());
                            detail.not_found = false;
                            detail.history = HistoryLoadState::Collapsed;
                        }
                        if let Some(editor) = ctrl.editor.as_mut()
                            && let Some(conflict) = editor.conflict.as_mut()
                        {
                            conflict.current_rev = latest.row_rev;
                            conflict.latest =
                                ConflictLatestState::Loaded(latest);
                        }
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Fresh { value: None, .. }) => {
                        if let Some(detail) = ctrl.detail.as_mut()
                            && detail.item_id == item_id_for_match
                        {
                            detail.item = None;
                            detail.not_found = true;
                            detail.history = HistoryLoadState::Collapsed;
                        }
                        if let Some(editor) = ctrl.editor.as_mut()
                            && let Some(conflict) = editor.conflict.as_mut()
                        {
                            conflict.latest = ConflictLatestState::Deleted;
                        }
                        cx.notify();
                    }
                    Ok(ScopedReadOutcome::Stale { .. }) => {
                        if retry_count == 0 {
                            ctrl.fetch_conflict_latest(
                                scope_for_retry,
                                item_id_for_match,
                                req_editor_epoch,
                                1,
                                cx,
                            );
                        } else if let Some(editor) = ctrl.editor.as_mut()
                            && let Some(conflict) = editor.conflict.as_mut()
                        {
                            conflict.latest = ConflictLatestState::Error;
                            cx.notify();
                        }
                    }
                    Err(_) => {
                        if let Some(editor) = ctrl.editor.as_mut()
                            && let Some(conflict) = editor.conflict.as_mut()
                        {
                            conflict.latest = ConflictLatestState::Error;
                            cx.notify();
                        }
                    }
                }
            });
        }));
    }

    /// Rebases the editor onto the loaded latest revision while keeping the user's draft intact.
    pub(super) fn rebase_conflict_keep_draft(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(ConflictLatestState::Loaded(latest)) =
            editor.conflict.as_ref().map(|c| &c.latest)
        else {
            return;
        };
        let next_rev = latest.row_rev;
        editor.conflict = None;
        if let MemoryEditorMode::Edit { expected_rev, .. } = &mut editor.mode {
            *expected_rev = next_rev;
        }
        editor.error = None;
        cx.notify();
    }

    /// Replaces the draft with the loaded latest saved version after a version conflict.
    pub(super) fn adopt_conflict_latest(&mut self, cx: &mut Context<'_, Self>) {
        let Some(editor) = self.editor.as_mut() else {
            return;
        };
        let Some(ConflictLatestState::Loaded(_)) =
            editor.conflict.as_ref().map(|c| &c.latest)
        else {
            return;
        };
        let Some(conflict) = editor.conflict.take() else {
            return;
        };
        let ConflictLatestState::Loaded(latest) = conflict.latest else {
            return;
        };
        if let MemoryEditorMode::Edit { expected_rev, .. } = &mut editor.mode {
            *expected_rev = latest.row_rev;
        }
        editor.category = latest.category;
        editor.initial_title.clone_from(&latest.title);
        editor.initial_body.clone_from(&latest.body);
        editor.initial_category = latest.category;
        editor.inputs_touched = false;
        editor.error = None;
        self.pending_inputs
            .set_input(&self.item_title, latest.title, cx);
        self.pending_inputs
            .set_textarea(&self.item_body, latest.body, cx);
        cx.notify();
    }

    pub(super) fn request_close_item_editor(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.editor.as_ref().is_some_and(|e| e.saving) {
            return;
        }
        self.picker = MemoryPicker::None;
        if self.is_item_editor_dirty(cx) {
            self.discard_target = Some(DiscardReturnTarget::ItemEditor);
            cx.emit(LocalMemoryEvent::OpenDialog(
                ActiveDialog::MemoryDiscardConfirm,
            ));
            cx.notify();
            return;
        }
        self.close_item_editor_immediately(cx);
    }

    /// Dismisses an unsubmitted chat-originated memory editor (and its stacked
    /// discard confirmation, if it targets `ItemEditor`) when leaving Studio
    /// (`NAV-05`). Leaves in-flight saves, manual editors, and `SubjectEditor`
    /// discard confirmations untouched, and does not queue a redundant
    /// `CloseDialog` event because the caller clears `active_dialog` directly.
    pub(in crate::app::personalization) fn dismiss_idle_chat_source_editor(
        &mut self,
        for_discard_confirm: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if for_discard_confirm
            && self.discard_target != Some(DiscardReturnTarget::ItemEditor)
        {
            return false;
        }
        if !self
            .editor
            .as_ref()
            .is_some_and(|e| e.chat_source.is_some() && !e.saving)
        {
            return false;
        }
        if self.discard_target == Some(DiscardReturnTarget::ItemEditor) {
            self.discard_target = None;
        }
        self.clear_item_editor_state();
        cx.notify();
        true
    }

    fn clear_item_editor_state(&mut self) {
        self.editor = None;
        self.conflict_task = None;
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        self.picker = MemoryPicker::None;
    }

    pub(super) fn close_item_editor_immediately(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let returning_to_detail =
            self.editor.as_ref().is_some_and(|e| {
                matches!(e.mode, MemoryEditorMode::Edit { .. })
            }) && self.detail.is_some();
        self.clear_item_editor_state();
        if returning_to_detail {
            cx.emit(LocalMemoryEvent::OpenDialog(ActiveDialog::MemoryDetail));
        } else {
            cx.emit(LocalMemoryEvent::CloseDialog);
        }
        cx.notify();
    }
}
