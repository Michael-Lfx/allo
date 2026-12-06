//! `ComposerView` prompt history recall (`Up`/`Down`), input change & blur
//! event handlers, and debounced background workspace mention / draft saves.

use std::path::PathBuf;
use std::time::Duration;

use flowy_ui as theme;
use gpui::{Context, Entity, EntityInputHandler as _, Window};
use gpui_kit::base::input::{
    MoveDown as EditorMoveDown, MoveUp as EditorMoveUp, TextareaState,
};

use crate::completion::mention_search::{
    MENTION_SEARCH_DEBOUNCE_MS, MentionSource as _, WorkspaceFileMentionSource,
};
use crate::input::auto_link_detector::LinkConversionTrigger;
use crate::persistence::draft_store::DRAFT_SAVE_DEBOUNCE_MS;
use crate::state::ComposerSurfaceMode;
use crate::view::ComposerView;

impl ComposerView {
    pub(crate) fn handle_history_recall(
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

    pub(crate) fn handle_prompt_blur(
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

    pub(crate) fn handle_prompt_change(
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

    pub(crate) fn schedule_debounced_draft_save(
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
}
