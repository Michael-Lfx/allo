//! Smart drop/file routing (`ExternalPaths` & `+` menu), clipboard image
//! staging, long-paste folding (`>=32 KB` or `>=400 lines`), `Ctrl+Shift+V`
//! raw paste, and lightweight `PastedSnippet` preview popover.

use std::path::PathBuf;

use flowy_agent::{AttachmentReference, ContextReference};
use flowy_studio_ports::file_kind::{self, FileKind};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClipboardEntry, ClipboardItem, Context,
    EntityInputHandler as _, FontWeight, SharedString, Window, anchored,
    deferred, div, point, prelude::*, px,
};

use crate::attachment_tray::mime_from_path;
use crate::context_chips::ContextChipKind;
use crate::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata,
};
use crate::persistence::draft_staging::{
    read_staged_text, should_fold_long_paste, stage_clipboard_image,
    stage_pasted_text,
};
use crate::state::ComposerEvent;
use crate::view::ComposerView;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnippetPreviewState {
    pub staging_id: String,
    pub label: String,
    pub body: String,
    pub byte_len: usize,
    pub line_count: usize,
}

enum LocalPathRoute {
    Unsafe,
    WorkspaceToken(String, Box<ComposerTokenMetadata>),
    TrayAttachment(AttachmentReference),
}

fn resolve_workspace_key(
    workspace_root: Option<&std::path::Path>,
) -> (Option<PathBuf>, Option<String>) {
    let resolved = workspace_root.map(|r| {
        flowy_studio_ports::resolve_safe_local_dir(r)
            .unwrap_or_else(|| r.to_path_buf())
    });
    let key = resolved
        .as_ref()
        .map(|r| flowy_studio_ports::canonical_path_key(&r.to_string_lossy()))
        .filter(|k| !k.is_empty());
    (resolved, key)
}

fn classify_local_path(
    raw_path: &std::path::Path,
    resolved_workspace_root: Option<&std::path::Path>,
    workspace_key: Option<&str>,
) -> LocalPathRoute {
    let Some(safe_path) = flowy_studio_ports::resolve_safe_local_file(
        &raw_path.to_string_lossy(),
    ) else {
        return LocalPathRoute::Unsafe;
    };
    let Ok(meta) = flowy_core::fs::symlink_metadata(&safe_path) else {
        return LocalPathRoute::Unsafe;
    };
    if meta.file_type().is_symlink()
        || flowy_studio_ports::is_link_or_unsafe_reparse(&safe_path, &meta)
        || !meta.is_file()
    {
        return LocalPathRoute::Unsafe;
    }
    let display_name = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .map_or_else(|| safe_path.display().to_string(), str::to_owned);
    let is_image = file_kind::from_path(&display_name) == Some(FileKind::Image);
    let safe_key =
        flowy_studio_ports::canonical_path_key(&safe_path.to_string_lossy());
    let inside_workspace = workspace_key.is_some_and(|root| {
        let prefix = if root.ends_with('/') {
            root.to_owned()
        } else {
            format!("{root}/")
        };
        safe_key.starts_with(&prefix)
    });

    if !is_image && inside_workspace {
        let rel_label = resolved_workspace_root
            .and_then(|root| safe_path.strip_prefix(root).ok())
            .map_or_else(
                || display_name.clone(),
                |p| p.to_string_lossy().replace('\\', "/"),
            );
        let token_id = format!("file:{safe_key}");
        let token_meta = ComposerTokenMetadata {
            kind: ContextChipKind::WorkspaceFile,
            display_label: rel_label.clone(),
            canonical_text: format!("@{rel_label}"),
            skill: None,
            reference: Some(ContextReference::WorkspaceFile {
                path: safe_path,
                display_label: Some(rel_label),
                is_dir: false,
            }),
            attachment: None,
        };
        LocalPathRoute::WorkspaceToken(token_id, Box::new(token_meta))
    } else {
        LocalPathRoute::TrayAttachment(AttachmentReference {
            mime: mime_from_path(&safe_path),
            display_name,
            byte_len: meta.len(),
            staged: false,
            path: safe_path,
        })
    }
}

fn append_token_to_content(
    base: &theme::InputContent,
    canonical_text: &str,
    token: theme::InlineToken,
) -> Option<theme::InputContent> {
    let mut text = base.text().to_string();
    if text
        .chars()
        .next_back()
        .is_some_and(|ch| !ch.is_whitespace())
    {
        text.push(' ');
    }
    let start = text.len();
    text.push_str(canonical_text);
    let end = text.len();
    text.push(' ');
    let mut next = theme::InputContent::new(text);
    for span in base.tokens() {
        next = next.with_token(span.range(), span.token().clone()).ok()?;
    }
    next.with_token(start..end, token).ok()
}

impl ComposerView {
    /// Routes validated local files (from `+` menu, drag-drop `ExternalPaths`,
    /// or clipboard `ExternalPaths`): non-image files inside the active bound
    /// workspace become inline `@file` pills; images and outside-workspace
    /// files route to the top `AttachmentTray`. Symlinks/reparse points fail
    /// closed.
    pub(crate) fn ingest_local_paths(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let (resolved_workspace_root, workspace_key) =
            resolve_workspace_key(self.state.mention_workspace_root.as_deref());
        let mut changed = false;
        let mut rejected_unsafe = false;

        for raw_path in paths {
            match classify_local_path(
                &raw_path,
                resolved_workspace_root.as_deref(),
                workspace_key.as_deref(),
            ) {
                LocalPathRoute::Unsafe => rejected_unsafe = true,
                LocalPathRoute::WorkspaceToken(token_id, token_meta) => {
                    let token = ComposerTokenCatalog::build_inline_token(
                        &token_id,
                        &token_meta,
                    );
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
                        self.host.register_token_entries(vec![(
                            token_id,
                            *token_meta,
                        )]);
                        changed = true;
                    }
                }
                LocalPathRoute::TrayAttachment(att) => {
                    if self.host.attachment_tray_mut().add_verified(att) {
                        changed = true;
                    }
                }
            }
        }

        if rejected_unsafe {
            cx.emit(ComposerEvent::Notice("composer.attachment_invalid"));
        }
        if changed {
            self.history_recall_index = None;
            let content = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&content, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
            cx.notify();
        }
    }

    /// Materializes queued local file paths without a `Window` so a draft can
    /// be stashed cleanly before switching views in the same GPUI update.
    /// Images and outside-workspace files enter `attachment_tray`; non-image
    /// files inside `workspace_root` are appended as inline `@file` tokens onto
    /// `override_content` (or the live prompt when `None`). Unsafe paths fail
    /// closed and emit `ComposerEvent::Notice("composer.attachment_invalid")`.
    /// Does not write `draft_store`; callers must flush via
    /// `stash_current_draft`.
    pub fn stage_local_files_for_stash(
        &mut self,
        paths: &[PathBuf],
        workspace_root: Option<&std::path::Path>,
        override_content: Option<&theme::InputContent>,
        cx: &mut Context<'_, Self>,
    ) -> (bool, Option<theme::InputContent>) {
        let (resolved_root, workspace_key) =
            resolve_workspace_key(workspace_root);
        let mut tray_changed = false;
        let mut rejected_unsafe = false;
        let mut content: Option<theme::InputContent> = None;
        let mut content_changed = false;

        for raw_path in paths {
            match classify_local_path(
                raw_path,
                resolved_root.as_deref(),
                workspace_key.as_deref(),
            ) {
                LocalPathRoute::Unsafe => rejected_unsafe = true,
                LocalPathRoute::WorkspaceToken(token_id, token_meta) => {
                    let base = content.get_or_insert_with(|| {
                        override_content.cloned().unwrap_or_else(|| {
                            theme::RichTextarea::read_content(&self.prompt, cx)
                        })
                    });
                    let token = ComposerTokenCatalog::build_inline_token(
                        &token_id,
                        &token_meta,
                    );
                    if let Some(next) = append_token_to_content(
                        base,
                        &token_meta.canonical_text,
                        token,
                    ) {
                        self.host.register_token_entries(vec![(
                            token_id,
                            *token_meta,
                        )]);
                        *base = next;
                        content_changed = true;
                    }
                }
                LocalPathRoute::TrayAttachment(att) => {
                    if self.host.attachment_tray_mut().add_verified(att) {
                        tray_changed = true;
                    }
                }
            }
        }

        if rejected_unsafe {
            cx.emit(ComposerEvent::Notice("composer.attachment_invalid"));
        }
        if tray_changed || content_changed {
            self.history_recall_index = None;
        }
        (tray_changed, content_changed.then_some(content).flatten())
    }

    pub(crate) fn remove_attachment(
        &mut self,
        id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.host.attachment_tray_mut().remove(id) {
            let content = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&content, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
            cx.notify();
        }
    }

    /// Handles normal Paste: routes clipboard images into `<data_dir>/composer_staged/`,
    /// external file paths through smart drop routing, and long text (`>=32KB`
    /// or `>=400 lines`) into a folded `PastedSnippet` inline pill.
    pub(crate) fn handle_composer_paste(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(item) = cx.read_from_clipboard() else {
            self.pending_paste_linkify = true;
            return;
        };

        for entry in item.entries() {
            if let ClipboardEntry::Image(img) = entry
                && let Some(root) = self.host.store_root()
                && let Ok((_, path, byte_len)) =
                    stage_clipboard_image(root, img)
            {
                let display_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("pasted.png")
                    .to_owned();
                let att = AttachmentReference {
                    path,
                    mime: "image/png".to_owned(),
                    display_name,
                    byte_len,
                    staged: true,
                };
                if self.host.attachment_tray_mut().add_verified(att) {
                    self.history_recall_index = None;
                    let content =
                        theme::RichTextarea::read_content(&self.prompt, cx);
                    self.host.record_draft_edit(
                        &content,
                        self.state.active_quote.clone(),
                    );
                    self.schedule_debounced_draft_save(cx);
                    cx.notify();
                }
                cx.stop_propagation();
                return;
            }
            if let ClipboardEntry::ExternalPaths(ext) = entry {
                self.ingest_local_paths(ext.paths().to_vec(), window, cx);
                cx.stop_propagation();
                return;
            }
        }

        if let Some(text) = item.text()
            && should_fold_long_paste(&text)
            && self.fold_long_pasted_text(&text, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        self.pending_paste_linkify = true;
    }

    /// Handles `Ctrl+Shift+V` raw paste: inserts clipboard text verbatim
    /// bypassing long-paste folding.
    pub(crate) fn handle_composer_paste_raw(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(raw) = cx.read_from_clipboard().and_then(|item| item.text())
        else {
            return;
        };
        if raw.is_empty() {
            return;
        }
        self.pending_paste_linkify = true;
        self.prompt.update(cx, |editor, cx| {
            editor.replace_text_in_range(None, &raw, window, cx);
        });
        cx.notify();
    }

    pub(crate) fn fold_long_pasted_text(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(root) = self.host.store_root() else {
            return false;
        };
        let Ok((staging_id, staged_path, byte_len, line_count)) =
            stage_pasted_text(root, text)
        else {
            return false;
        };
        let preview_excerpt: String = text.chars().take(180).collect();
        let display_label =
            format!("{} ({line_count})", self.t("composer.pasted_label"));
        let token_id = format!("pasted:{staging_id}");
        let meta = ComposerTokenMetadata {
            kind: ContextChipKind::PastedSnippet,
            display_label,
            canonical_text: format!("[pasted:{staging_id}]"),
            skill: None,
            reference: Some(ContextReference::PastedSnippet {
                staging_id,
                staged_path: Some(staged_path),
                byte_len: byte_len as u64,
                line_count,
                preview: Some(preview_excerpt),
            }),
            attachment: None,
        };
        let token = ComposerTokenCatalog::build_inline_token(&token_id, &meta);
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
            self.host.register_token_entries(vec![(token_id, meta)]);
            let content = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&content, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub(crate) fn open_pasted_snippet_preview(
        &mut self,
        staging_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let token_id = format!("pasted:{staging_id}");
        let meta = self.host.token_catalog().get(&token_id).cloned();
        let (label, byte_len, line_count, preview_fallback) =
            match meta.as_ref().and_then(|m| m.reference.as_ref()) {
                Some(ContextReference::PastedSnippet {
                    byte_len,
                    line_count,
                    preview,
                    ..
                }) => (
                    meta.as_ref().map_or_else(
                        || token_id.clone(),
                        |m| m.display_label.clone(),
                    ),
                    *byte_len as usize,
                    *line_count,
                    preview.clone().unwrap_or_default(),
                ),
                _ => (token_id, 0, 0, String::new()),
            };
        let body = self
            .host
            .store_root()
            .and_then(|root| read_staged_text(root, staging_id))
            .unwrap_or(preview_fallback);
        self.active_snippet_preview = Some(SnippetPreviewState {
            staging_id: staging_id.to_owned(),
            label,
            body,
            byte_len,
            line_count,
        });
        cx.notify();
    }

    pub(crate) fn pasted_snippet_preview_popover(
        &self,
        snippet: &SnippetPreviewState,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let staging_id = snippet.staging_id.clone();
        let copy_body = snippet.body.clone();
        let anchor_pos =
            theme::TextareaCaretAnchor::from_state_caret(&self.prompt, cx)
                .map_or_else(
                    || {
                        let bounds = self.prompt.read(cx).input_bounds();
                        point(bounds.origin.x, bounds.origin.y - px(6.))
                    },
                    |anchor| anchor.origin_above(px(6.)),
                );
        let meta_line = format!(
            "{} · {} lines · {} B",
            snippet.label, snippet.line_count, snippet.byte_len
        );
        let card = div()
            .id("composer-pasted-snippet-preview")
            .debug_selector(|| "composer-pasted-snippet-preview".to_owned())
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.active_snippet_preview = None;
                cx.notify();
            }))
            .w(px(360.))
            .max_h(px(240.))
            .p(self.theme.space(10.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .shadow_md()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font(theme::ui_font())
                            .text_size(self.theme.helper_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(flowy_ui::selectable::label(meta_line)),
                    )
                    .child(
                        theme::interactive(
                            "composer-snippet-close",
                            self.t("composer.pasted_preview_title"),
                            &self.theme,
                        )
                        .size(px(20.))
                        .rounded(self.theme.radius_pill())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(self.theme.muted())
                        .cursor_pointer()
                        .child(theme::icons::x().size(px(11.)))
                        .on_click(cx.listener(
                            |this, _, _, cx| {
                                this.active_snippet_preview = None;
                                cx.notify();
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft())
                    .overflow_hidden()
                    .child(
                        theme::scroll_area(
                            "composer-snippet-body",
                            &self.theme,
                        )
                        .a11y_label(self.t("a11y.scroll_source_code"))
                        .debug_selector(|| "composer-snippet-body".to_owned())
                        .w_full()
                        .max_h_viewport(px(136.))
                        .scrollbar_inset(px(4.))
                        .viewport_style(|s| s.p(px(8.)))
                        .child(
                            div()
                                .w_full()
                                .font(theme::mono_font())
                                .text_size(self.theme.caption_size())
                                .text_color(self.theme.ink())
                                .whitespace_normal()
                                .child(SharedString::from(
                                    snippet.body.clone(),
                                )),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(6.))
                    .child(
                        theme::Button::new(
                            "composer-snippet-copy",
                            self.t("composer.pasted_copy"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.write_to_clipboard(
                                    ClipboardItem::new_string(
                                        copy_body.clone(),
                                    ),
                                );
                            },
                        )),
                    )
                    .child(
                        theme::Button::new(
                            "composer-snippet-remove",
                            self.t("composer.pasted_remove"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.remove_pasted_snippet_token(
                                    &staging_id,
                                    window,
                                    cx,
                                );
                            },
                        )),
                    ),
            );

        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .position(anchor_pos)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .into_any_element()
    }

    fn remove_pasted_snippet_token(
        &mut self,
        staging_id: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let token_id = format!("pasted:{staging_id}");
        let content = theme::RichTextarea::read_content(&self.prompt, cx);
        if let Some(span) = content
            .tokens()
            .iter()
            .find(|s| s.token().id().as_ref() == token_id)
        {
            crate::state::ComposerHost::remove_token_range(
                &self.prompt,
                span.range(),
                window,
                cx,
            );
            let next = theme::RichTextarea::read_content(&self.prompt, cx);
            self.host
                .record_draft_edit(&next, self.state.active_quote.clone());
            self.schedule_debounced_draft_save(cx);
        }
        self.active_snippet_preview = None;
        cx.notify();
    }
}
