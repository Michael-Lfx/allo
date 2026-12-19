//! `ComposerView` external control surface, programmatic content updates,
//! token/skill/attachment insertion, and draft/submission transaction bridges.

mod history;
mod links_and_tokens;

use std::path::PathBuf;

use flowy_agent::{PromptSubmission, SkillInvocationRef};
use flowy_studio_ports::SkillChip;
use flowy_ui as theme;
use gpui::{Context, EntityInputHandler as _, Focusable as _, Window};

use crate::completion::trigger_machine::{TriggerKind, detect_trigger};
use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata, SkillInsertOutcome,
};
use crate::memory_preview::{
    MemoryPreviewAddOutcome, MemoryPreviewDraft, MemoryPreviewEntry,
    MemoryPreviewRevalidationReport, MemoryPreviewToken,
};
use crate::quote::{ActiveQuote, truncate_quote_excerpt};
use crate::state::{
    ComposerEvent, ComposerSurfaceMode, PendingSubmitTransaction,
    SubmitCommitDisposition,
};
use crate::view::ComposerView;

impl ComposerView {
    /// Shared inline Skill insertion path for `+ -> Skills` and external callers.
    pub fn mount_skill(
        &mut self,
        skill: &SkillInvocationRef,
        focus_editor: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> SkillInsertOutcome {
        self.history_recall_index = None;
        let outcome = self.host.insert_or_focus_skill(
            skill,
            None,
            &self.prompt,
            window,
            cx,
        );
        match &outcome {
            SkillInsertOutcome::Inserted => {
                if focus_editor {
                    self.focus_prompt(window, cx);
                }
                let content =
                    theme::RichTextarea::read_content(&self.prompt, cx);
                self.host.record_draft_edit(
                    &content,
                    self.state.active_quote.clone(),
                );
                self.schedule_debounced_draft_save(cx);
            }
            SkillInsertOutcome::FocusedExisting(token_id) => {
                if focus_editor {
                    self.focus_prompt(window, cx);
                }
                self.pulse_token(token_id.clone());
            }
            SkillInsertOutcome::LimitReached => {
                cx.emit(ComposerEvent::SkillLimitReached);
            }
            SkillInsertOutcome::DeferredByEditor
            | SkillInsertOutcome::Failed => {}
        }
        cx.notify();
        outcome
    }

    pub fn prepare_skill_prefill_content(
        &mut self,
        skill: &SkillChip,
        prompt_body: &str,
    ) -> theme::InputContent {
        self.host.prepare_skill_prefill_content(skill, prompt_body)
    }

    pub fn prepare_submission_prefill_content(
        &mut self,
        fallback_text: &str,
        submission: Option<&PromptSubmission>,
        active_quote: Option<ActiveQuote>,
    ) -> theme::InputContent {
        let pasted_label = self.t("composer.pasted_label");
        let content = self.host.prepare_submission_prefill_content(
            fallback_text,
            submission,
            &pasted_label,
        );
        self.host.record_draft_edit(&content, active_quote);
        self.host.flush_drafts();
        content
    }

    /// Focuses the composer editor and programmatically opens the `@` mention
    /// completion popover without losing existing inline tokens or IME preedit.
    pub fn trigger_at_mention(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.focus_prompt(window, cx);
        self.history_recall_index = None;
        self.host.reset_trigger_dismissal();
        let has_ime = self.prompt.update(cx, |editor, cx| {
            editor.marked_text_range(window, cx).is_some()
        });
        if has_ime {
            cx.notify();
            return;
        }
        let (value, selected, token_ranges) = {
            let editor = self.prompt.read(cx);
            let content = editor.content();
            let mut ranges = Vec::with_capacity(content.tokens().len());
            for span in content.tokens() {
                ranges.push(span.range());
            }
            (content.text().to_owned(), editor.selected_range(), ranges)
        };
        let sel_start = value.floor_char_boundary(selected.start);
        let prev_char = value[..sel_start].chars().next_back();
        if selected.is_empty()
            && prev_char == Some('@')
            && detect_trigger(&value, sel_start, &token_ranges)
                .is_some_and(|matched| matched.kind == TriggerKind::Mention)
        {
            let prompt = self.prompt.clone();
            self.handle_prompt_change(&prompt, cx);
            cx.notify();
            return;
        }
        let insertion = if prev_char.is_some_and(|ch| !ch.is_whitespace()) {
            " @"
        } else {
            "@"
        };
        self.prompt.update(cx, |editor, cx| {
            editor.replace_text_in_range(None, insertion, window, cx);
        });
        // Ensure completion evaluates synchronously even if InputEvent::Change
        // defers across observers in headless GPUI tests (or when switching
        // directly from an already-open `/` popup into `@`).
        if self.host.active_trigger_kind() != Some(TriggerKind::Mention) {
            let prompt = self.prompt.clone();
            self.handle_prompt_change(&prompt, cx);
        }
        cx.notify();
    }

    /// Inserts validated local files via the unified smart-routing entry:
    /// workspace files become inline `@file` pills; images and external files
    /// route to the top `AttachmentTray`.
    pub fn insert_local_files(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.ingest_local_paths(paths, window, cx);
    }

    /// Appends a pre-verified staged attachment (e.g. raster image copied out
    /// of `ArtifactStore` into `composer_staged/`) into the attachment tray.
    pub fn insert_staged_attachment(
        &mut self,
        attachment: flowy_agent::AttachmentReference,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.history_recall_index = None;
        if self.host.attachment_tray_mut().add_verified(attachment) {
            let content = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&content, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
        }
        self.focus_prompt(window, cx);
        cx.notify();
    }

    /// Inserts an inline `@deliverable` atomic chip for a Library artifact and
    /// focuses the composer editor without overwriting highlighted draft text.
    pub fn insert_deliverable_token(
        &mut self,
        artifact_id: &str,
        display_name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let has_ime = self.prompt.update(cx, |editor, cx| {
            editor.marked_text_range(window, cx).is_some()
        });
        if has_ime {
            self.focus_prompt(window, cx);
            cx.notify();
            return;
        }
        self.history_recall_index = None;
        let label = if display_name.trim().is_empty() {
            artifact_id.to_owned()
        } else {
            display_name.trim().to_owned()
        };
        let token_id = format!("artifact:{artifact_id}");
        let token_meta = ComposerTokenMetadata {
            kind: ContextChipKind::DeliverableArtifact,
            display_label: label.clone(),
            canonical_text: format!("@{label}"),
            skill: None,
            reference: Some(
                flowy_agent::ContextReference::DeliverableArtifact {
                    artifact_id: artifact_id.to_owned(),
                    display_name: Some(label),
                },
            ),
            attachment: None,
        };
        let needs_trailing_space = self.prompt.update(cx, |editor, cx| {
            let (insert_at, needs_leading, needs_trailing) = {
                let value = editor.value();
                let insert_at =
                    value.floor_char_boundary(editor.selected_range().end);
                let prev = value[..insert_at].chars().next_back();
                let next = value[insert_at..].chars().next();
                (
                    insert_at,
                    prev.is_some_and(|ch| !ch.is_whitespace()),
                    next.is_none_or(|ch| !ch.is_whitespace()),
                )
            };
            editor.set_selected_range(insert_at..insert_at, cx);
            if needs_leading {
                editor.replace_text_in_range(None, " ", window, cx);
            }
            needs_trailing
        });
        let token =
            ComposerTokenCatalog::build_inline_token(&token_id, &token_meta);
        if matches!(
            theme::RichTextarea::insert_token(
                &self.prompt,
                None,
                token,
                window,
                cx,
            ),
            Ok(true)
        ) {
            self.host
                .register_token_entries(vec![(token_id, token_meta)]);
            if needs_trailing_space {
                self.prompt.update(cx, |editor, cx| {
                    editor.replace_text_in_range(None, " ", window, cx);
                });
            }
            let content = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&content, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
        }
        self.focus_prompt(window, cx);
        cx.notify();
    }

    pub fn focus_prompt(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let fh = self.prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    #[must_use]
    pub const fn is_completion_open(&self) -> bool {
        self.host.is_popup_open()
    }

    #[must_use]
    pub fn is_editor_empty(&self, cx: &gpui::App) -> bool {
        let editor = self.prompt.read(cx);
        editor.value().trim().is_empty()
            && editor.tokens().is_empty()
            && self.host.attachment_tray().is_empty()
    }

    #[must_use]
    pub fn has_invalid_attachments(&self) -> bool {
        self.host.attachment_tray().has_invalid()
    }

    /// Clears non-text transient composer state (attachment tray, snippet
    /// preview, and hovered token tooltip) across session/home transitions.
    pub fn clear_transient_state(&mut self) {
        self.host.attachment_tray_mut().clear();
        self.host.memory_preview_mut().clear();
        self.active_snippet_preview = None;
        self.hovered_token_tip = None;
        self.history_recall_index = None;
    }

    pub fn add_memory_preview(
        &mut self,
        draft: MemoryPreviewDraft,
        cx: &mut Context<'_, Self>,
    ) -> MemoryPreviewAddOutcome {
        let outcome = self.host.memory_preview_mut().add(draft);
        if matches!(outcome, MemoryPreviewAddOutcome::Added { .. }) {
            cx.notify();
        }
        outcome
    }

    pub fn remove_memory_preview(
        &mut self,
        item_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let changed = self.host.memory_preview_mut().remove(item_id);
        if changed {
            cx.notify();
        }
        changed
    }

    pub fn clear_memory_preview(&mut self, cx: &mut Context<'_, Self>) -> bool {
        let changed = self.host.memory_preview_mut().clear();
        if changed {
            cx.notify();
        }
        changed
    }

    pub fn flush_drafts(&mut self) {
        self.host.flush_drafts();
    }

    #[must_use]
    pub fn memory_preview_entries(&self) -> &[MemoryPreviewEntry] {
        self.host.memory_preview().entries()
    }

    #[must_use]
    pub fn memory_picker_count(&self) -> Option<usize> {
        (self.state.show_memory_picker_button
            && !self.state.legacy_standard_session)
            .then(|| self.host.memory_preview().len())
    }

    #[must_use]
    pub fn memory_preview_tokens(&self) -> Vec<MemoryPreviewToken> {
        self.host.memory_preview().snapshot_tokens()
    }

    #[must_use]
    pub fn memory_preview_selection_refs(
        &self,
    ) -> Vec<flowy_memory::PreviewSelectionRef> {
        self.host.memory_preview().selection_refs()
    }

    pub fn retain_memory_preview_not_in(
        &mut self,
        snapshotted: &[MemoryPreviewToken],
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let changed = self
            .host
            .memory_preview_mut()
            .retain_not_in_tokens(snapshotted);
        if changed {
            cx.notify();
        }
        changed
    }

    pub fn apply_memory_preview_revalidation(
        &mut self,
        checked: &[MemoryPreviewToken],
        resolutions: &[flowy_memory::PreviewItemStatus],
        cx: &mut Context<'_, Self>,
    ) -> MemoryPreviewRevalidationReport {
        let report = self
            .host
            .memory_preview_mut()
            .apply_revalidation(checked, resolutions);
        if report.changed {
            cx.notify();
        }
        report
    }

    #[must_use]
    pub fn recoverable_home_draft_excerpt(&self) -> Option<String> {
        let snap = self.host.recoverable_home_draft()?;
        Some(truncate_quote_excerpt(&snap.text, 56))
    }

    pub(crate) fn restore_home_draft_in_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some((content, quote)) = self.host.restore_home_draft() {
            self.apply_programmatic_content(content, window, cx);
            cx.emit(ComposerEvent::HomeDraftRestored(quote));
        }
    }

    pub(crate) fn dismiss_home_draft_in_view(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.dismiss_home_draft();
        cx.emit(ComposerEvent::HomeDraftDismissed);
    }

    /// Applies programmatic prompt content without recording a draft edit or
    /// auto-opening completion popups.
    ///
    /// Used for session switch restore, starter fill, and post-send clear.
    pub fn apply_programmatic_content(
        &mut self,
        content: theme::InputContent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.suppress_programmatic_change = true;
        self.history_recall_index = None;
        self.pending_paste_linkify = false;
        self.pending_linkify_retry = None;
        self.hovered_token_tip = None;
        self.active_snippet_preview = None;
        self.host.close_popup();
        self.mention_search_task = None;
        self.prompt.update(cx, |state, cx| {
            state.set_value(content, window, cx);
            let end = state.value().len();
            state.set_selected_range(end..end, cx);
        });
        self.suppress_programmatic_change = false;
        cx.notify();
    }

    /// Compiles live (or queued programmatic) [`theme::InputContent`] into
    /// [`PromptSubmission`] using registered inline token metadata and quote.
    #[must_use]
    pub fn compile_submission(
        &self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<&ActiveQuote>,
        cx: &gpui::App,
    ) -> PromptSubmission {
        let content = override_content.cloned().unwrap_or_else(|| {
            theme::RichTextarea::read_content(&self.prompt, cx)
        });
        self.host.compile_submission(&content, active_quote)
    }

    /// Returns the unmodified pre-compile raw UTF-8 text ONLY when the editor
    /// holds pure plain text with zero inline tokens, no active quote, and no attachments.
    #[must_use]
    pub fn read_raw_plain_text(
        &self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<&ActiveQuote>,
        cx: &gpui::App,
    ) -> Option<String> {
        if active_quote.is_some()
            || !self.host.attachment_tray().is_empty()
            || self.has_invalid_attachments()
        {
            return None;
        }
        let content = override_content.cloned().unwrap_or_else(|| {
            theme::RichTextarea::read_content(&self.prompt, cx)
        });
        if !content.tokens().is_empty() {
            return None;
        }
        let raw = content.text();
        (!raw.trim().is_empty()).then(|| raw.as_str().to_owned())
    }

    pub fn begin_submit_transaction(
        &mut self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<ActiveQuote>,
        cx: &mut Context<'_, Self>,
    ) {
        self.history_recall_index = None;
        let content = override_content.cloned().unwrap_or_else(|| {
            theme::RichTextarea::read_content(&self.prompt, cx)
        });
        self.host.begin_submit_transaction(content, active_quote);
        cx.notify();
    }

    pub fn commit_submit_transaction(
        &mut self,
        disposition: SubmitCommitDisposition<'_>,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.commit_submit_transaction(disposition);
        cx.notify();
    }

    pub fn commit_deferred_submission(
        &mut self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<ActiveQuote>,
        cx: &mut Context<'_, Self>,
    ) {
        self.begin_submit_transaction(override_content, active_quote, cx);
        self.host.commit_submit_transaction(
            SubmitCommitDisposition::ClearActiveSession,
        );
        cx.notify();
    }

    pub fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.host.rollback_submit_transaction()
    }

    pub const fn discard_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.host.discard_submit_transaction()
    }

    pub fn restore_chat_draft(
        &mut self,
        session_id: &str,
    ) -> Option<(theme::InputContent, Option<ActiveQuote>)> {
        self.host.restore_chat_draft(session_id)
    }

    /// Stashes the current unbound Home draft without switching out of
    /// `HomeDraft` mode or bumping `surface_flip_epoch`.
    pub fn stash_home_draft(
        &mut self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<ActiveQuote>,
        cx: &gpui::App,
    ) {
        self.stash_current_draft(
            crate::persistence::draft_store::HOME_DRAFT_KEY,
            override_content,
            active_quote,
            cx,
        );
    }

    pub fn stash_current_draft(
        &mut self,
        draft_key: &str,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<ActiveQuote>,
        cx: &gpui::App,
    ) {
        let content = override_content.cloned().unwrap_or_else(|| {
            theme::RichTextarea::read_content(&self.prompt, cx)
        });
        let prev_mode = self.host.surface_mode();
        let (target_mode, target_session) =
            if draft_key == crate::persistence::draft_store::HOME_DRAFT_KEY {
                (ComposerSurfaceMode::HomeDraft, None)
            } else {
                (ComposerSurfaceMode::ActiveChat, Some(draft_key))
            };
        self.host.sync_surface_mode(target_mode, target_session);
        self.host.record_draft_edit(&content, active_quote);
        self.host.flush_drafts();
        self.host.sync_surface_mode(
            prev_mode,
            self.state.active_session_id.as_deref(),
        );
    }

    /// Appends a pre-verified staged attachment directly into the live
    /// attachment tray without requiring a `Window` or recording a draft edit.
    /// Returns `true` when the tray changed; callers must flush via
    /// [`Self::stash_current_draft`].
    pub fn stage_attachment_for_tray(
        &mut self,
        attachment: flowy_agent::AttachmentReference,
    ) -> bool {
        let added = self.host.attachment_tray_mut().add_verified(attachment);
        if added {
            self.history_recall_index = None;
        }
        added
    }

    /// Removes a persisted non-active draft by key and flushes immediately
    /// without altering the active draft key, attachment tray, token catalog,
    /// editor text, or any in-flight submit transaction.
    pub fn remove_inactive_draft(&mut self, draft_key: &str) -> bool {
        self.host.remove_inactive_draft(draft_key)
    }
}
