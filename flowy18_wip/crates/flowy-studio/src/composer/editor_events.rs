//! `ComposerView` input change/blur handlers, L1 link-pill scheduling,
//! debounced workspace mentions & draft saves, canonical clipboard copy/cut,
//! inline token click/hover handlers, and draft/submission lifecycle helpers.

use std::path::PathBuf;
use std::time::Duration;

use flowy_agent::{PromptSubmission, SkillInvocationRef};
use flowy_ui as theme;
use gpui::{
    ClipboardItem, Context, Entity, EntityInputHandler as _, Focusable as _,
    Window, prelude::*,
};
use gpui_kit::base::input::{
    MoveDown as EditorMoveDown, MoveUp as EditorMoveUp, TextareaState,
};

use crate::composer::completion::mention_search::{
    MENTION_SEARCH_DEBOUNCE_MS, MentionSource as _, WorkspaceFileMentionSource,
};
use crate::composer::completion::trigger_machine::{
    TriggerKind, detect_trigger,
};
use crate::composer::input::auto_link_detector::{
    LinkConversionTrigger, plan_link_pills,
};
use crate::composer::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata, SkillInsertOutcome,
    render_composer_token, resolve_token_click, resolve_token_tooltip,
};
use crate::composer::persistence::draft_store::DRAFT_SAVE_DEBOUNCE_MS;
use crate::composer::persistence::submission_compiler::serialize_selection_for_clipboard;
use crate::composer::state::{
    ComposerEvent, ComposerSurfaceMode, PendingSubmitTransaction,
    SubmitCommitDisposition,
};
use crate::composer::view::ComposerView;
use crate::context_chips::{ContextChipAction, ContextChipKind};
use crate::ports::SkillChip;
use crate::quote::{ActiveQuote, truncate_quote_excerpt};

impl ComposerView {
    pub(super) fn pulse_token(&mut self, token_id: String) {
        self.token_pulse_epoch = self.token_pulse_epoch.wrapping_add(1);
        self.pulsed_token = Some((token_id, self.token_pulse_epoch));
    }

    /// Shared inline Skill insertion path for `+ -> Skills` and external callers.
    pub(crate) fn mount_skill(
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

    pub(crate) fn prepare_skill_prefill_content(
        &mut self,
        skill: &SkillChip,
        prompt_body: &str,
    ) -> theme::InputContent {
        self.host.prepare_skill_prefill_content(skill, prompt_body)
    }

    pub(crate) fn prepare_submission_prefill_content(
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
    pub(crate) fn trigger_at_mention(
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
    pub(crate) fn insert_local_files(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.ingest_local_paths(paths, window, cx);
    }

    /// Appends a pre-verified staged attachment (e.g. raster image copied out
    /// of `ArtifactStore` into `composer_staged/`) into the attachment tray.
    pub(crate) fn insert_staged_attachment(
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
    pub(crate) fn insert_deliverable_token(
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

    pub(crate) fn focus_prompt(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let fh = self.prompt.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
    }

    #[must_use]
    pub(crate) const fn is_completion_open(&self) -> bool {
        self.host.is_popup_open()
    }

    #[must_use]
    pub(crate) fn is_editor_empty(&self, cx: &gpui::App) -> bool {
        let editor = self.prompt.read(cx);
        editor.value().trim().is_empty()
            && editor.tokens().is_empty()
            && self.host.attachment_tray().is_empty()
    }

    #[must_use]
    pub(crate) fn has_invalid_attachments(&self) -> bool {
        self.host.attachment_tray().has_invalid()
    }

    /// Clears non-text transient composer state (attachment tray, snippet
    /// preview, and hovered token tooltip) across session/home transitions.
    pub(crate) fn clear_transient_state(&mut self) {
        self.host.attachment_tray_mut().clear();
        self.active_snippet_preview = None;
        self.hovered_token_tip = None;
        self.history_recall_index = None;
    }

    #[must_use]
    pub(crate) fn recoverable_home_draft_excerpt(&self) -> Option<String> {
        let snap = self.host.recoverable_home_draft()?;
        Some(truncate_quote_excerpt(&snap.text, 56))
    }

    pub(super) fn restore_home_draft_in_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some((content, quote)) = self.host.restore_home_draft() {
            self.apply_programmatic_content(content, window, cx);
            cx.emit(ComposerEvent::HomeDraftRestored(quote));
        }
    }

    pub(super) fn dismiss_home_draft_in_view(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.dismiss_home_draft();
        cx.emit(ComposerEvent::HomeDraftDismissed);
    }

    /// Applies programmatic prompt content (session switch restore, starter
    /// fill, post-send clear) without triggering `record_draft_edit` or
    /// `evaluate_completion` against the wrong session or reopening popups.
    pub(crate) fn apply_programmatic_content(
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

    pub(super) fn handle_history_recall(
        &mut self,
        direction: isize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let forward_arrow =
            |window: &mut Window, cx: &mut Context<'_, Self>| {
                let action: Box<dyn gpui::Action> = if direction < 0 {
                    Box::new(EditorMoveUp)
                } else {
                    Box::new(EditorMoveDown)
                };
                window.dispatch_action(action, cx);
            };
        if self.host.is_popup_open() {
            return;
        }
        let has_ime = self.prompt.update(cx, |editor, cx| {
            editor.marked_text_range(window, cx).is_some()
        });
        if has_ime {
            return;
        }
        let history_len = self.state.sent_prompt_history.len();
        let has_non_text_context = self.state.active_quote.is_some()
            || !self.host.attachment_tray().is_empty()
            || !self.prompt.read(cx).tokens().is_empty();
        if self.state.surface_mode != ComposerSurfaceMode::ActiveChat
            || history_len == 0
            || has_non_text_context
        {
            self.history_recall_index = None;
            forward_arrow(window, cx);
            return;
        }
        let Some(current) = self.history_recall_index else {
            if direction < 0 && self.is_editor_empty(cx) {
                let next_idx = history_len - 1;
                let text = self.state.sent_prompt_history[next_idx].clone();
                self.apply_recalled_prompt(Some(next_idx), text, window, cx);
            } else {
                forward_arrow(window, cx);
            }
            return;
        };
        let current = current.min(history_len - 1);
        let (at_boundary, has_selection) = {
            let editor = self.prompt.read(cx);
            let value = editor.value();
            let line = editor.cursor_position().line as usize;
            let cursor =
                value.floor_char_boundary(editor.cursor().min(value.len()));
            let col_bytes = value[..cursor]
                .rfind('\n')
                .map_or(cursor, |nl| cursor - nl - 1);
            let display_map = editor.display_map();
            let display_rows = display_map.display_row_count();
            let (row, last_row) = if display_rows > 0 {
                let dp = display_map.buffer_pos_to_display_pos(
                    gpui_kit::base::input::BufferPoint::new(line, col_bytes),
                );
                (dp.row, display_rows - 1)
            } else {
                (line, value.bytes().filter(|&b| b == b'\n').count())
            };
            let at_edge = if direction < 0 {
                row == 0
            } else {
                row >= last_row
            };
            (at_edge, !editor.selected_range().is_empty())
        };
        if has_selection || !at_boundary {
            forward_arrow(window, cx);
            return;
        }
        if direction < 0 {
            if current > 0 {
                let next_idx = current - 1;
                let text = self.state.sent_prompt_history[next_idx].clone();
                self.apply_recalled_prompt(Some(next_idx), text, window, cx);
            }
        } else if current + 1 < history_len {
            let next_idx = current + 1;
            let text = self.state.sent_prompt_history[next_idx].clone();
            self.apply_recalled_prompt(Some(next_idx), text, window, cx);
        } else {
            self.apply_recalled_prompt(None, String::new(), window, cx);
        }
    }

    fn apply_recalled_prompt(
        &mut self,
        next_index: Option<usize>,
        text: String,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.apply_programmatic_content(
            theme::InputContent::new(text),
            window,
            cx,
        );
        self.history_recall_index = next_index;
    }

    /// Compiles live (or queued programmatic) [`theme::InputContent`] into
    /// [`PromptSubmission`] using registered inline token metadata and quote.
    #[must_use]
    pub(crate) fn compile_submission(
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

    pub(crate) fn begin_submit_transaction(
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

    pub(crate) fn commit_submit_transaction(
        &mut self,
        disposition: SubmitCommitDisposition<'_>,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.commit_submit_transaction(disposition);
        cx.notify();
    }

    pub(crate) fn commit_deferred_submission(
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

    pub(crate) fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.host.rollback_submit_transaction()
    }

    pub(crate) const fn discard_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.host.discard_submit_transaction()
    }

    pub(crate) fn restore_chat_draft(
        &mut self,
        session_id: &str,
    ) -> Option<(theme::InputContent, Option<ActiveQuote>)> {
        self.host.restore_chat_draft(session_id)
    }

    pub(crate) fn stash_current_draft(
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
        self.host.sync_surface_mode(
            ComposerSurfaceMode::ActiveChat,
            Some(draft_key),
        );
        self.host.record_draft_edit(&content, active_quote);
        self.host.flush_drafts();
        self.host.sync_surface_mode(
            prev_mode,
            self.state.active_session_id.as_deref(),
        );
    }

    pub(super) fn handle_prompt_blur(
        &mut self,
        prompt: &Entity<TextareaState>,
        cx: &mut Context<'_, Self>,
    ) {
        self.pending_paste_linkify = false;
        self.hovered_token_tip = None;
        self.active_snippet_preview = None;
        if self.host.is_popup_open() {
            self.host.close_popup();
        }
        let (content, caret) = {
            let editor = prompt.read(cx);
            (editor.content(), editor.cursor())
        };
        let _ = self.apply_link_pills(
            &content,
            caret,
            LinkConversionTrigger::PasteOrBlur,
            cx,
        );
        self.host.flush_drafts();
    }

    pub(super) fn apply_link_pills(
        &mut self,
        content: &theme::InputContent,
        caret: usize,
        trigger: LinkConversionTrigger,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let plan = plan_link_pills(
            content,
            caret,
            trigger,
            &self.state.deliverables,
            &self.state.threads,
        )
        .or_else(|| {
            let deferred = self.pending_linkify_retry?;
            plan_link_pills(
                content,
                caret,
                deferred,
                &self.state.deliverables,
                &self.state.threads,
            )
        });
        let Some(plan) = plan else {
            self.pending_linkify_retry = None;
            return false;
        };
        match theme::RichTextarea::sync_tokens(
            &self.prompt,
            plan.next_content,
            cx,
        ) {
            Ok(true) => {
                self.host.register_token_entries(plan.new_entries);
                self.pending_linkify_retry = None;
                true
            }
            Ok(false) => {
                let preserved = match (self.pending_linkify_retry, trigger) {
                    (Some(LinkConversionTrigger::PasteOrBlur), _)
                    | (_, LinkConversionTrigger::PasteOrBlur) => {
                        LinkConversionTrigger::PasteOrBlur
                    }
                    _ => LinkConversionTrigger::Delimiter,
                };
                self.pending_linkify_retry = Some(preserved);
                false
            }
            Err(_) => {
                self.pending_linkify_retry = None;
                false
            }
        }
    }

    /// Retries any deferred URL/path pill conversion after IME composition or
    /// selection splits settle.
    #[cfg(test)]
    pub(crate) fn retry_deferred_link_pills(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(trigger) = self.pending_linkify_retry else {
            return false;
        };
        let (content, caret) = {
            let editor = self.prompt.read(cx);
            (editor.content(), editor.cursor())
        };
        self.apply_link_pills(&content, caret, trigger, cx)
    }

    pub(super) fn handle_prompt_change(
        &mut self,
        prompt: &Entity<TextareaState>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.suppress_programmatic_change {
            return;
        }
        self.history_recall_index = None;
        self.hovered_token_tip = None;
        let trigger = if std::mem::take(&mut self.pending_paste_linkify) {
            LinkConversionTrigger::PasteOrBlur
        } else {
            LinkConversionTrigger::Delimiter
        };
        let (mut content, mut caret) = {
            let editor = prompt.read(cx);
            (editor.content(), editor.cursor())
        };
        if self.apply_link_pills(&content, caret, trigger, cx) {
            let editor = prompt.read(cx);
            content = editor.content();
            caret = editor.cursor();
        }

        let new_cmd_label = self.t("composer.slash_new_desc");
        let clear_cmd_label = self.t("composer.slash_clear_desc");
        let was_open = self.host.is_popup_open();
        let prev_top = self.current_highlight_top();
        let (changed, pending_scan) = self.host.evaluate_completion(
            &content,
            caret,
            &self.state,
            &new_cmd_label,
            &clear_cmd_label,
        );
        if changed {
            if !was_open && self.host.is_popup_open() {
                let next_top = self.current_highlight_top();
                self.highlight_prev_top = next_top;
                self.highlight_target_top = next_top;
            } else {
                self.update_highlight_target(prev_top);
            }
        }
        if let Some((seq, root, query)) = pending_scan {
            self.schedule_debounced_workspace_mentions(seq, root, query, cx);
        } else {
            self.mention_search_task = None;
        }
        self.host
            .record_draft_edit(&content, self.state.active_quote.clone());
        self.schedule_debounced_draft_save(cx);
    }

    fn schedule_debounced_workspace_mentions(
        &mut self,
        seq: u64,
        root: PathBuf,
        query: String,
        cx: &Context<'_, Self>,
    ) {
        self.mention_search_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(MENTION_SEARCH_DEBOUNCE_MS))
                .await;
            let matches = cx
                .background_executor()
                .spawn(async move {
                    WorkspaceFileMentionSource::new(Some(root))
                        .search(&query, 6)
                })
                .await;
            let _ = weak.update(cx, |composer, cx| {
                let prev = composer.current_highlight_top();
                if composer.host.apply_async_workspace_mentions(seq, matches) {
                    composer.update_highlight_target(prev);
                    cx.notify();
                }
            });
        }));
    }

    pub(super) fn schedule_debounced_draft_save(
        &mut self,
        cx: &Context<'_, Self>,
    ) {
        self.draft_save_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(DRAFT_SAVE_DEBOUNCE_MS))
                .await;
            let _ = weak.update(cx, |composer, _| {
                composer.host.flush_drafts();
            });
        }));
    }

    pub(super) fn handle_canonical_clipboard(
        &self,
        is_cut: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (content, selected) = {
            let editor = self.prompt.read(cx);
            (editor.content(), editor.selected_range())
        };
        if selected.is_empty() {
            return;
        }
        let touches_token = content.tokens().iter().any(|span| {
            let r = span.range();
            r.start < selected.end && r.end > selected.start
        });
        if !touches_token {
            return;
        }
        let serialized = serialize_selection_for_clipboard(
            &content,
            selected,
            self.host.token_catalog(),
        );
        cx.write_to_clipboard(ClipboardItem::new_string(serialized));
        if is_cut {
            self.prompt.update(cx, |editor, cx| {
                editor.replace_text_in_range(None, "", window, cx);
            });
        }
        cx.stop_propagation();
    }

    pub(super) fn build_token_handlers(
        &self,
        cx: &Context<'_, Self>,
    ) -> theme::InlineTokenHandlers {
        let catalog_snapshot = self.host.token_catalog().clone();
        let render_theme = self.theme;
        let pulsed_token = self.pulsed_token.clone();
        let weak_click = cx.entity().downgrade();
        let weak_hover = cx.entity().downgrade();
        theme::InlineTokenHandlers::new()
            .with_renderer(move |ctx, appearance, _, _| {
                let id = ctx.token().id();
                let pill = render_composer_token(
                    ctx,
                    appearance,
                    catalog_snapshot.get(id.as_ref()),
                    render_theme,
                );
                if let Some((_, epoch)) =
                    pulsed_token.as_ref().filter(|(pid, _)| pid == id.as_ref())
                {
                    theme::motion::token_revive(
                        ("composer-token-pulse", *epoch),
                        render_theme.focus_ring(),
                        appearance.corner_radius,
                        render_theme.motion_policy(),
                        pill,
                    )
                } else {
                    pill.into_any_element()
                }
            })
            .on_click(move |event, _, cx| {
                let token = event.token().clone();
                let _ = weak_click.update(cx, |composer, cx| {
                    if let Some(action) = resolve_token_click(
                        &token,
                        composer.host.token_catalog(),
                    ) {
                        match action {
                            ContextChipAction::InspectPastedSnippet(id) => {
                                composer.open_pasted_snippet_preview(&id, cx);
                            }
                            other => {
                                cx.emit(ComposerEvent::TokenActivated(other));
                            }
                        }
                    }
                });
            })
            .on_hover(move |event, _, cx| {
                let token = event.token().clone();
                let bounds = event.bounds();
                let entered = event.is_hovered();
                let _ = weak_hover.update(cx, |composer, cx| {
                    if entered {
                        let tip = resolve_token_tooltip(
                            &token,
                            composer.host.token_catalog(),
                        );
                        composer.hovered_token_tip = tip
                            .map(|text| (token.id().to_string(), text, bounds));
                    } else if composer
                        .hovered_token_tip
                        .as_ref()
                        .is_some_and(|(id, _, _)| id == token.id().as_ref())
                    {
                        composer.hovered_token_tip = None;
                    }
                    cx.notify();
                });
            })
    }
}
