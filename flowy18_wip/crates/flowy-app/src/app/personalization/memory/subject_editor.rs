//! Subject (Matter / Contact) create, rename, archive/restore, and unsaved-draft
//! discard confirmation actions for [`LocalMemoryController`].

use flowy_memory::{
    CreateSubjectInput, MemoryError, MemorySubject, SubjectKind,
    UpdateSubjectInput,
};
use gpui::Context;

use super::controller::{LocalMemoryController, LocalMemoryEvent};
use super::detail_actions::await_memory_op;
use super::state::{
    DiscardReturnTarget, MemoryFormError, MemoryLoadState, MemoryPageBanner,
    MemoryPicker, MemorySubjectEditorState, MemoryTab, validate_subject_draft,
};
use crate::app::state::ActiveDialog;

impl LocalMemoryController {
    pub(super) fn open_create_subject_editor(
        &mut self,
        kind: SubjectKind,
        cx: &mut Context<'_, Self>,
    ) {
        self.picker = MemoryPicker::None;
        self.pending_inputs.set_input(&self.subject_name, "", cx);
        self.pending_inputs.set_input(&self.contact_org, "", cx);
        self.subject_editor = Some(MemorySubjectEditorState {
            kind,
            editing: None,
            initial_name: String::new(),
            initial_org: String::new(),
            inputs_touched: false,
            saving: false,
            error: None,
            conflict_rev: None,
        });
        cx.emit(LocalMemoryEvent::OpenDialog(
            ActiveDialog::MemorySubjectEditor,
        ));
        cx.notify();
    }

    pub(super) fn open_edit_subject_editor(
        &mut self,
        subject: MemorySubject,
        cx: &mut Context<'_, Self>,
    ) {
        if subject.archived || subject.kind == SubjectKind::SelfSubject {
            return;
        }
        self.picker = MemoryPicker::None;
        let org = subject.contact_org.unwrap_or_default();
        self.pending_inputs.set_input(
            &self.subject_name,
            subject.name.clone(),
            cx,
        );
        self.pending_inputs
            .set_input(&self.contact_org, org.clone(), cx);
        self.subject_editor = Some(MemorySubjectEditorState {
            kind: subject.kind,
            editing: Some((subject.id, subject.row_rev)),
            initial_name: subject.name,
            initial_org: org,
            inputs_touched: false,
            saving: false,
            error: None,
            conflict_rev: None,
        });
        cx.emit(LocalMemoryEvent::OpenDialog(
            ActiveDialog::MemorySubjectEditor,
        ));
        cx.notify();
    }

    pub(super) fn mark_subject_editor_touched(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(editor) = self.subject_editor.as_mut() {
            editor.inputs_touched = true;
            if editor.error.is_some() || editor.conflict_rev.is_some() {
                editor.error = None;
                editor.conflict_rev = None;
            }
            cx.notify();
        }
    }

    pub(super) fn is_subject_editor_dirty(
        &self,
        cx: &Context<'_, Self>,
    ) -> bool {
        let Some(editor) = self.subject_editor.as_ref() else {
            return false;
        };
        if !editor.inputs_touched {
            return false;
        }
        let name = self.subject_name.read(cx).value();
        let org = self.contact_org.read(cx).value();
        name.as_str() != editor.initial_name
            || (editor.kind == SubjectKind::Contact
                && org.as_str() != editor.initial_org)
    }

    pub(super) fn submit_subject_editor(&mut self, cx: &mut Context<'_, Self>) {
        let Some(svc) = self.service.clone() else {
            return;
        };
        let name_raw = self.subject_name.read(cx).value().to_string();
        let org_raw = self.contact_org.read(cx).value().to_string();
        let Some(editor) = self.subject_editor.as_mut() else {
            return;
        };
        if editor.saving {
            return;
        }
        let kind = editor.kind;
        let (name, contact_org) =
            match validate_subject_draft(kind, &name_raw, &org_raw) {
                Ok(valid) => valid,
                Err(err) => {
                    editor.error = Some(err);
                    cx.notify();
                    return;
                }
            };
        editor.saving = true;
        editor.error = None;
        let editing = editor.editing.clone();
        let sign_out_epoch = self.sign_out_epoch;

        self.mutation_task = Some(cx.spawn(async move |weak, cx| {
            let result = match editing {
                None => {
                    await_memory_op(
                        cx,
                        svc.create_subject(CreateSubjectInput {
                            kind,
                            name,
                            contact_org,
                        }),
                    )
                    .await
                }
                Some((subject_id, expected_rev)) => {
                    await_memory_op(
                        cx,
                        svc.update_subject(UpdateSubjectInput {
                            subject_id,
                            expected_rev,
                            name,
                            contact_org,
                        }),
                    )
                    .await
                }
            };
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                match result {
                    Ok(saved) => {
                        ctrl.subject_editor = None;
                        ctrl.discard_target = None;
                        match saved.kind {
                            SubjectKind::Matter => {
                                ctrl.selected_matter_id = Some(saved.id);
                            }
                            SubjectKind::Contact => {
                                ctrl.selected_contact_id = Some(saved.id);
                                ctrl.contact_scope_matter_id = None;
                            }
                            SubjectKind::SelfSubject => {}
                        }
                        cx.emit(LocalMemoryEvent::CloseDialog);
                        ctrl.reload_subjects_and_items(cx);
                    }
                    Err(MemoryError::Conflict { current_rev, .. }) => {
                        // Preserve user's typed name/org draft inside the modal while refreshing subjects.
                        if let Some(ed) = ctrl.subject_editor.as_mut() {
                            ed.saving = false;
                            ed.error = None;
                            ed.conflict_rev = Some(current_rev);
                        }
                        ctrl.reload_subjects_and_items(cx);
                    }
                    Err(_) => {
                        if let Some(ed) = ctrl.subject_editor.as_mut() {
                            ed.saving = false;
                            ed.error = Some(MemoryFormError::SaveFailed);
                        }
                        cx.notify();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(super) fn archive_or_restore_subject(
        &mut self,
        subject_id: String,
        expected_rev: i64,
        archive: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.subject_mutation_busy {
            return;
        }
        let Some(svc) = self.service.clone() else {
            return;
        };
        let sign_out_epoch = self.sign_out_epoch;
        self.subject_mutation_busy = true;
        self.page_banner = None;
        self.subject_action_task = Some(cx.spawn(async move |weak, cx| {
            let result = if archive {
                await_memory_op(
                    cx,
                    svc.archive_subject(subject_id, expected_rev),
                )
                .await
            } else {
                await_memory_op(
                    cx,
                    svc.restore_subject(subject_id, expected_rev),
                )
                .await
            };
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.sign_out_epoch != sign_out_epoch {
                    return;
                }
                ctrl.subject_mutation_busy = false;
                match result {
                    Ok(_) => {
                        ctrl.page_banner = None;
                    }
                    Err(MemoryError::Conflict { current_rev, .. }) => {
                        ctrl.page_banner =
                            Some(MemoryPageBanner::SubjectConflict {
                                current_rev,
                            });
                    }
                    Err(MemoryError::NotFound) => {
                        ctrl.page_banner =
                            Some(MemoryPageBanner::NotFoundRefreshed);
                    }
                    Err(_) => {
                        ctrl.page_banner =
                            Some(MemoryPageBanner::Error("memory.save_failed"));
                    }
                }
                ctrl.reload_subjects_and_items(cx);
            });
        }));
        cx.notify();
    }

    pub(super) fn request_close_subject_editor(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.subject_editor.as_ref().is_some_and(|e| e.saving) {
            return;
        }
        if self.is_subject_editor_dirty(cx) {
            self.discard_target = Some(DiscardReturnTarget::SubjectEditor);
            cx.emit(LocalMemoryEvent::OpenDialog(
                ActiveDialog::MemoryDiscardConfirm,
            ));
            cx.notify();
            return;
        }
        self.close_subject_editor_immediately(cx);
    }

    pub(super) fn cancel_discard_confirm(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(target) = self.discard_target.take() else {
            cx.emit(LocalMemoryEvent::CloseDialog);
            return;
        };
        let dialog = match target {
            DiscardReturnTarget::ItemEditor => ActiveDialog::MemoryEditor,
            DiscardReturnTarget::SubjectEditor => {
                ActiveDialog::MemorySubjectEditor
            }
        };
        cx.emit(LocalMemoryEvent::OpenDialog(dialog));
        cx.notify();
    }

    pub(super) fn confirm_discard_draft(&mut self, cx: &mut Context<'_, Self>) {
        let target = self.discard_target.take();
        match target {
            Some(DiscardReturnTarget::ItemEditor) => {
                self.close_item_editor_immediately(cx);
            }
            Some(DiscardReturnTarget::SubjectEditor) => {
                self.close_subject_editor_immediately(cx);
            }
            None => cx.emit(LocalMemoryEvent::CloseDialog),
        }
    }

    fn close_subject_editor_immediately(&mut self, cx: &mut Context<'_, Self>) {
        self.subject_editor = None;
        cx.emit(LocalMemoryEvent::CloseDialog);
        cx.notify();
    }

    /// Cancels in-flight page background reads and advances read epochs when
    /// navigating away from Memory Management or leaving `Section::More`.
    pub(in crate::app::personalization) fn pause_background_reads(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.query_epoch = self.query_epoch.wrapping_add(1);
        self.subjects_epoch = self.subjects_epoch.wrapping_add(1);
        self.detail_epoch = self.detail_epoch.wrapping_add(1);
        self.history_epoch = self.history_epoch.wrapping_add(1);
        self.usage_epoch = self.usage_epoch.wrapping_add(1);
        if let Some(svc) = self.service.as_ref() {
            let _ = svc.invalidate_queries();
        }
        self.subjects_task = None;
        self.items_task = None;
        self.cleanup_task = None;
        self.loading_more = false;
        self.cleanup_retrying = false;
        self.picker = MemoryPicker::None;
        cx.notify();
    }

    /// Clears all transient UI/modal/search/draft state and invalidates in-flight queries
    /// on sign-out or service switch while keeping `memory.sqlite` intact on disk.
    pub(in crate::app::personalization) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.sign_out_epoch = self.sign_out_epoch.wrapping_add(1);
        self.query_epoch = self.query_epoch.wrapping_add(1);
        self.subjects_epoch = self.subjects_epoch.wrapping_add(1);
        self.detail_epoch = self.detail_epoch.wrapping_add(1);
        self.history_epoch = self.history_epoch.wrapping_add(1);
        self.usage_epoch = self.usage_epoch.wrapping_add(1);
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        if let Some(svc) = self.service.as_ref() {
            let _ = svc.invalidate_queries();
        }
        self.opening = false;
        self.subject_mutation_busy = false;
        self.open_task = None;
        self.subjects_task = None;
        self.items_task = None;
        self.detail_task = None;
        self.history_task = None;
        self.usage_task = None;
        self.conflict_task = None;
        self.mutation_task = None;
        self.subject_action_task = None;
        self.cleanup_task = None;
        self.tab = MemoryTab::SelfTab;
        self.narrow_pane_open = false;
        self.search_text.clear();
        self.show_muted = false;
        self.show_archived = false;
        self.matters.clear();
        self.contacts.clear();
        self.selected_matter_id = None;
        self.selected_contact_id = None;
        self.contact_scope_matter_id = None;
        self.load_state = MemoryLoadState::Idle;
        self.items.clear();
        self.has_more = false;
        self.loading_more = false;
        self.cleanup_pending = false;
        self.cleanup_retrying = false;
        self.page_banner = None;
        self.picker = MemoryPicker::None;
        self.detail = None;
        self.forget = None;
        self.editor = None;
        self.subject_editor = None;
        self.discard_target = None;
        self.editor_context_matter_id = None;
        self.pending_restore_focus = None;
        self.pending_inputs.set_input(&self.search_query, "", cx);
        self.pending_inputs.set_input(&self.item_title, "", cx);
        self.pending_inputs.set_textarea(&self.item_body, "", cx);
        self.pending_inputs.set_input(&self.subject_name, "", cx);
        self.pending_inputs.set_input(&self.contact_org, "", cx);
        cx.notify();
    }
}
