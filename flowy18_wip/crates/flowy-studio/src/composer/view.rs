//! `ComposerView`: unified Home/Chat composer card, regular flex toolbar,
//! focus elevation, `soft_wrap_spring` height, `send_launch`, `home_to_chat_flip`,
//! canonical clipboard capture, L1 link/path pill sync, and popover mounting.

use std::path::PathBuf;
use std::time::Duration;

use flowy_agent::{Model, PromptSubmission, SkillInvocationRef};
use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{
    Anchor, Bounds, BoxShadow, ClipboardItem, Context, Edges, Entity,
    EntityInputHandler as _, EventEmitter, ExternalPaths, Focusable as _,
    Pixels, Render, SharedString, Subscription, Task, Window, anchored,
    deferred, div, point, prelude::*, px,
};
use gpui_kit::base::input::{
    Copy as EditorCopy, Cut as EditorCut, Enter as EditorEnter,
    Escape as EditorEscape, InputEvent, MoveDown as EditorMoveDown,
    MoveUp as EditorMoveUp, Paste as EditorPaste, TextareaState,
};

use crate::composer::banners::{
    ActiveQuote, home_draft_recovery_banner, legacy_handoff_banner,
    quote_banner, revision_banner,
};
use crate::composer::completion_popover::{
    ComposerPasteRaw, ComposerPopupConfirm, ComposerPopupDismiss,
    ComposerPopupNext, ComposerPopupPrev, ComposerPopupTabConfirm,
    install_composer_keybindings,
};
use crate::composer::draft_store::DRAFT_SAVE_DEBOUNCE_MS;
use crate::composer::host::{
    ComposerEvent, ComposerHost, ComposerSurfaceMode, ComposerViewState,
    PendingSubmitTransaction, SkillInsertOutcome,
};
use crate::composer::link_pills::{LinkConversionTrigger, plan_link_pills};
use crate::composer::mention_search::{
    MENTION_SEARCH_DEBOUNCE_MS, MentionSource as _, WorkspaceFileMentionSource,
};
use crate::composer::paste_drop::SnippetPreviewState;
use crate::composer::submission_compiler::serialize_selection_for_clipboard;
use crate::composer::token_catalog::{
    TokenVisualAction, render_composer_token, resolve_token_click,
    resolve_token_tooltip,
};
use crate::ports::SkillChip;

/// Enter pressed while the composer owns focus.
#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct SubmitComposer;

/// Unified Home/Chat composer view owning `ComposerHost` while the chat feed
/// stays cached.
pub struct ComposerView {
    pub(super) ui: theme::UiContext,
    pub(super) theme: theme::ResolvedTheme,
    pub(super) prompt: Entity<TextareaState>,
    pub(super) i18n: I18n,
    pub(super) host: ComposerHost,
    pub(super) state: ComposerViewState,
    pub(crate) running: bool,
    pub(super) highlight_prev_top: f32,
    pub(super) highlight_target_top: f32,
    pub(super) highlight_anim_epoch: u64,
    pub(super) suppress_programmatic_change: bool,
    pub(super) pending_paste_linkify: bool,
    pending_linkify_retry: Option<LinkConversionTrigger>,
    hovered_token_tip: Option<(String, String, Bounds<Pixels>)>,
    pub(super) pulsed_token: Option<(String, u64)>,
    pub(super) token_pulse_epoch: u64,
    pub(super) active_snippet_preview: Option<SnippetPreviewState>,
    draft_save_task: Option<Task<()>>,
    mention_search_task: Option<Task<()>>,
    _theme_sub: Subscription,
    _prompt_sub: Subscription,
}

impl std::fmt::Debug for ComposerView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposerView")
            .field("surface_mode", &self.host.surface_mode())
            .field("popup_open", &self.host.is_popup_open())
            .field("running", &self.running)
            .finish_non_exhaustive()
    }
}

/// Compatibility alias preserving `StudioPanel`'s existing field naming.
pub type ChatComposer = ComposerView;

impl EventEmitter<ComposerEvent> for ComposerView {}

impl ComposerView {
    pub(crate) fn new(
        ui: theme::UiContext,
        prompt: Entity<TextareaState>,
        i18n: I18n,
        model: Model,
        store_root: Option<&std::path::Path>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        install_composer_keybindings(cx);
        let theme = ui.snapshot(cx);
        let theme_sub = cx.observe(&ui.theme, |composer, entity, cx| {
            composer.theme = entity.read(cx).resolved();
            cx.notify();
        });
        let prompt_sub = cx.subscribe(
            &prompt,
            |composer, prompt_entity, event: &InputEvent, cx| {
                match event {
                    InputEvent::Change => {
                        composer.handle_prompt_change(&prompt_entity, cx);
                    }
                    InputEvent::Blur => {
                        composer.pending_paste_linkify = false;
                        composer.hovered_token_tip = None;
                        composer.active_snippet_preview = None;
                        if composer.host.is_popup_open() {
                            composer.host.close_popup();
                        }
                        let (content, caret) = {
                            let editor = prompt_entity.read(cx);
                            (editor.content(), editor.cursor())
                        };
                        let _ = composer.apply_link_pills(
                            &content,
                            caret,
                            LinkConversionTrigger::PasteOrBlur,
                            cx,
                        );
                        composer.host.flush_drafts();
                    }
                    InputEvent::Focus | InputEvent::PressEnter { .. } => {}
                }
                cx.notify();
            },
        );
        let initial_state = ComposerViewState {
            surface_mode: ComposerSurfaceMode::HomeDraft,
            active_session_id: None,
            model,
            model_menu_open: false,
            running: false,
            stopping: false,
            legacy_standard_session: false,
            model_label: SharedString::default(),
            cloud_ready: false,
            show_workspace_picker: true,
            workspace_menu_open: false,
            workspace_label: SharedString::default(),
            workspace_full_path: None,
            workspace_bound: false,
            mention_workspace_root: None,
            installed_skills: Vec::new(),
            deliverables: Vec::new(),
            threads: Vec::new(),
            active_quote: None,
            revision_target: None,
            draft_recovery: None,
            add_menu_open: false,
        };
        Self {
            ui,
            theme,
            prompt,
            i18n,
            host: ComposerHost::new(store_root),
            state: initial_state,
            running: false,
            highlight_prev_top: 0.0,
            highlight_target_top: 0.0,
            highlight_anim_epoch: 0,
            suppress_programmatic_change: false,
            pending_paste_linkify: false,
            pending_linkify_retry: None,
            hovered_token_tip: None,
            pulsed_token: None,
            token_pulse_epoch: 0,
            active_snippet_preview: None,
            draft_save_task: None,
            mention_search_task: None,
            _theme_sub: theme_sub,
            _prompt_sub: prompt_sub,
        }
    }

    #[cfg(test)]
    pub(crate) const fn host(&self) -> &ComposerHost {
        &self.host
    }

    #[cfg(test)]
    pub(crate) const fn host_mut(&mut self) -> &mut ComposerHost {
        &mut self.host
    }

    #[must_use]
    pub(crate) fn mounted_skill_ids(&self, cx: &gpui::App) -> Vec<String> {
        let content = theme::RichTextarea::read_content(&self.prompt, cx);
        self.host.mounted_skill_ids(&content)
    }

    /// Synchronizes the composer's surface mode and active draft key eagerly
    /// on session or surface transitions (before the next `render` pass).
    pub(crate) fn sync_draft_context(
        &mut self,
        mode: ComposerSurfaceMode,
        active_session_id: Option<&str>,
    ) {
        self.host.sync_surface_mode(mode, active_session_id);
    }

    pub(crate) fn sync_state(
        &mut self,
        next: ComposerViewState,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state != next {
            self.host.sync_surface_mode(
                next.surface_mode,
                next.active_session_id.as_deref(),
            );
            self.running = next.running;
            self.state = next;
            cx.notify();
        }
    }

    pub(crate) fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    pub(super) fn pulse_token(&mut self, token_id: String) {
        self.token_pulse_epoch = self.token_pulse_epoch.wrapping_add(1);
        self.pulsed_token = Some((token_id, self.token_pulse_epoch));
    }

    /// Shared inline Skill insertion path for `+` menu and external callers.
    pub(crate) fn mount_skill(
        &mut self,
        skill: &SkillInvocationRef,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> SkillInsertOutcome {
        let outcome = self.host.insert_or_focus_skill(
            skill,
            None,
            &self.prompt,
            window,
            cx,
        );
        match &outcome {
            SkillInsertOutcome::Inserted => {
                let fh = self.prompt.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
                let content =
                    theme::RichTextarea::read_content(&self.prompt, cx);
                self.host.record_draft_edit(
                    &content,
                    self.state.active_quote.clone(),
                );
                self.schedule_debounced_draft_save(cx);
            }
            SkillInsertOutcome::FocusedExisting(token_id) => {
                let fh = self.prompt.read(cx).focus_handle(cx);
                window.focus(&fh, cx);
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
    }

    #[must_use]
    pub(crate) fn recoverable_home_draft_excerpt(&self) -> Option<String> {
        let snap = self.host.recoverable_home_draft()?;
        Some(crate::composer::banners::truncate_quote_excerpt(
            &snap.text, 56,
        ))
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
        let content = override_content.cloned().unwrap_or_else(|| {
            theme::RichTextarea::read_content(&self.prompt, cx)
        });
        self.host.begin_submit_transaction(content, active_quote);
        cx.notify();
    }

    pub(crate) fn commit_submit_transaction(
        &mut self,
        clear_draft: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.host.commit_submit_transaction(clear_draft);
        cx.notify();
    }

    pub(crate) fn commit_deferred_submission(
        &mut self,
        override_content: Option<&theme::InputContent>,
        active_quote: Option<ActiveQuote>,
        cx: &mut Context<'_, Self>,
    ) {
        self.begin_submit_transaction(override_content, active_quote, cx);
        self.host.commit_submit_transaction(true);
        cx.notify();
    }

    pub(crate) fn rollback_submit_transaction(
        &mut self,
    ) -> Option<PendingSubmitTransaction> {
        self.host.rollback_submit_transaction()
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

    pub(super) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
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

    fn handle_prompt_change(
        &mut self,
        prompt: &Entity<TextareaState>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.suppress_programmatic_change {
            return;
        }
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

    fn handle_canonical_clipboard(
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

    fn measured_editor_height_px(
        &self,
        prompt_value: &str,
        cx: &Context<'_, Self>,
    ) -> f32 {
        let editor = self.prompt.read(cx);
        if prompt_value.is_empty() && editor.tokens().is_empty() {
            return theme::motion::COMPOSER_MIN_HEIGHT;
        }
        let line_h = f32::from(
            editor
                .line_height()
                .unwrap_or_else(|| self.theme.multiline_line_height()),
        );
        let explicit_lines = prompt_value.split('\n').count().max(1);
        let visual_lines =
            editor.display_map().wrap_row_count().max(explicit_lines) as f32;
        f32::mul_add(line_h, visual_lines, 6.0).clamp(
            theme::motion::COMPOSER_MIN_HEIGHT,
            theme::motion::COMPOSER_MAX_HEIGHT,
        )
    }

    pub(super) fn composer_card_shadow(&self, focused: bool) -> Vec<BoxShadow> {
        let base = self.theme.ink();
        if !focused {
            let ambient = if self.theme.dark { 0.18 } else { 0.05 };
            return vec![BoxShadow {
                color: base.opacity(ambient).into(),
                offset: point(px(0.), px(2.)),
                blur_radius: px(8.),
                spread_radius: px(-2.),
                inset: false,
            }];
        }
        let (ambient, key) = if self.theme.dark {
            (0.28, 0.16)
        } else {
            (0.09, 0.05)
        };
        vec![
            BoxShadow {
                color: base.opacity(ambient).into(),
                offset: point(px(0.), px(6.)),
                blur_radius: px(20.),
                spread_radius: px(-4.),
                inset: false,
            },
            BoxShadow {
                color: base.opacity(key).into(),
                offset: point(px(0.), px(2.)),
                blur_radius: px(6.),
                spread_radius: px(-1.),
                inset: false,
            },
        ]
    }

    /// Calm personal-assistant composer shared across Home and Chat.
    pub(crate) fn chat_composer(
        &self,
        running: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let (prompt_value, has_tokens, editor_focused) = {
            let editor = self.prompt.read(cx);
            (
                editor.value().to_string(),
                !editor.tokens().is_empty(),
                editor.focus_handle(cx).is_focused(window),
            )
        };
        let has_draft = !prompt_value.trim().is_empty()
            || has_tokens
            || !self.host.attachment_tray().is_empty();
        let policy = self.theme.motion_policy();
        let target_height_px =
            self.measured_editor_height_px(&prompt_value, cx);
        let workspace_el = self.state.show_workspace_picker.then(|| {
            self.workspace_picker_trigger(window, cx).into_any_element()
        });
        let popup_open = self.host.is_popup_open();

        let catalog_snapshot = self.host.token_catalog().clone();
        let render_theme = self.theme;
        let pulsed_token = self.pulsed_token.clone();
        let weak_click = cx.entity().downgrade();
        let weak_hover = cx.entity().downgrade();
        let token_handlers = theme::InlineTokenHandlers::new()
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
                            TokenVisualAction::InspectPastedSnippet(id) => {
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
            });

        let rich_editor = div()
            .size_full()
            .pb(px(2.))
            .when(editor_focused && !has_draft, |el| el.opacity(0.86))
            .child(
                theme::RichTextarea::new(
                    "chat-prompt",
                    &self.prompt,
                    &self.theme,
                )
                .paddings(Edges {
                    top: px(2.),
                    right: px(0.),
                    bottom: px(2.),
                    left: px(0.),
                })
                .token_handlers(token_handlers),
            );

        let editor_shell = theme::motion::soft_wrap_spring(
            "composer-soft-wrap",
            target_height_px,
            policy,
            rich_editor,
        );

        let drag_ring = self.theme.focus_ring();
        let drag_bg = self.theme.status_active_bg();
        let tray_el = self.attachment_tray_strip(window, cx);
        let card = div()
            .id("composer-card")
            .debug_selector(|| "composer-card".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .rounded(self.theme.radius_composer())
            .border_1()
            .border_color(if editor_focused {
                self.theme.focus_ring()
            } else {
                self.theme.control_border()
            })
            .bg(self.theme.card())
            .shadow(self.composer_card_shadow(editor_focused))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.border_color(drag_ring).bg(drag_bg)
            })
            .on_drop::<ExternalPaths>(cx.listener(
                |this, external: &ExternalPaths, window, cx| {
                    this.ingest_local_paths(
                        external.paths().to_vec(),
                        window,
                        cx,
                    );
                },
            ))
            .px(self.theme.space(16.))
            .pt(self.theme.space(12.))
            .pb(self.theme.space(8.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .when_some(self.state.draft_recovery.as_ref(), |card, recovery| {
                card.child(home_draft_recovery_banner(
                    recovery,
                    self.theme,
                    cx.listener(|this, _, window, cx| {
                        this.restore_home_draft_in_view(window, cx);
                    }),
                    cx.listener(|this, _, _, cx| {
                        this.dismiss_home_draft_in_view(cx);
                    }),
                ))
            })
            .when(self.state.legacy_standard_session, |card| {
                card.child(legacy_handoff_banner(
                    self.theme,
                    &self.i18n,
                    cx.listener(|_, _, _, cx| {
                        cx.emit(ComposerEvent::ContinueInNewChat);
                    }),
                ))
            })
            .when_some(self.state.revision_target.as_ref(), |card, rev| {
                card.child(revision_banner(
                    rev,
                    self.theme,
                    &self.i18n,
                    cx.listener(|_, _, _, cx| {
                        cx.emit(ComposerEvent::ClearRevisionTarget);
                    }),
                ))
            })
            .when_some(self.state.active_quote.as_ref(), |card, quote| {
                card.child(quote_banner(
                    quote,
                    self.theme,
                    &self.i18n,
                    cx.listener(|_, _, _, cx| {
                        cx.emit(ComposerEvent::ClearQuote);
                    }),
                ))
            })
            .children(tray_el)
            .child(editor_shell)
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .child(self.add_menu_trigger(cx))
                            .children(workspace_el),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(self.model_selector(cx))
                            .child(
                                self.composer_submit(running, has_draft, cx),
                            ),
                    ),
            );

        let wrapped_card = if self.host.surface_flip_epoch() > 0 {
            theme::motion::home_to_chat_flip(
                ("composer-surface-flip", self.host.surface_flip_epoch()),
                36.0,
                policy,
                card,
            )
        } else {
            card.into_any_element()
        };

        let caret_popup =
            popup_open.then(|| self.caret_completion_popover(window, cx));
        let snippet_popup = (!popup_open)
            .then(|| {
                self.active_snippet_preview.as_ref().map(|snippet| {
                    self.pasted_snippet_preview_popover(snippet, cx)
                })
            })
            .flatten();
        let token_tooltip = (!popup_open && snippet_popup.is_none())
            .then(|| {
                self.hovered_token_tip.as_ref().map(|(_, tip, bounds)| {
                    deferred(
                        anchored()
                            .anchor(Anchor::BottomLeft)
                            .position(point(
                                bounds.left(),
                                bounds.top() - px(4.),
                            ))
                            .snap_to_window_with_margin(px(8.))
                            .child(theme::tooltip(
                                "composer-token-tooltip",
                                tip.clone(),
                                &self.theme,
                            )),
                    )
                    .into_any_element()
                })
            })
            .flatten();

        div()
            .id("chat-composer")
            .debug_selector(|| "chat-composer".to_owned())
            .key_context(if popup_open {
                "ComposerPopupOpen"
            } else if snippet_popup.is_some() {
                "ComposerSnippetOpen"
            } else {
                "ComposerEditor"
            })
            .capture_action(cx.listener(|this, _: &EditorPaste, window, cx| {
                this.handle_composer_paste(window, cx);
            }))
            .on_action(cx.listener(|this, _: &ComposerPasteRaw, window, cx| {
                this.handle_composer_paste_raw(window, cx);
            }))
            .capture_action(cx.listener(|this, _: &EditorCopy, window, cx| {
                this.handle_canonical_clipboard(false, window, cx);
            }))
            .capture_action(cx.listener(|this, _: &EditorCut, window, cx| {
                this.handle_canonical_clipboard(true, window, cx);
            }))
            .on_action(cx.listener(
                |this, _: &ComposerPopupPrev, window, cx| {
                    if this.host.is_popup_open() {
                        let prev = this.current_highlight_top();
                        this.host.move_popup_selection(-1);
                        this.update_highlight_target(prev);
                        cx.notify();
                    } else {
                        window.dispatch_action(Box::new(EditorMoveUp), cx);
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerPopupNext, window, cx| {
                    if this.host.is_popup_open() {
                        let prev = this.current_highlight_top();
                        this.host.move_popup_selection(1);
                        this.update_highlight_target(prev);
                        cx.notify();
                    } else {
                        window.dispatch_action(Box::new(EditorMoveDown), cx);
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerPopupConfirm, window, cx| {
                    if this.host.is_popup_open() {
                        this.confirm_popup_selection(None, window, cx);
                    } else {
                        window.dispatch_action(
                            Box::new(EditorEnter {
                                secondary: false,
                                shift: false,
                            }),
                            cx,
                        );
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerPopupTabConfirm, window, cx| {
                    if this.host.is_popup_open() {
                        this.confirm_popup_selection(None, window, cx);
                    } else {
                        window.focus_next(cx);
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerPopupDismiss, window, cx| {
                    if this.host.is_popup_open() {
                        this.host.dismiss_popup();
                        cx.notify();
                    } else if this.active_snippet_preview.is_some() {
                        this.active_snippet_preview = None;
                        cx.notify();
                    } else {
                        window.dispatch_action(Box::new(EditorEscape), cx);
                    }
                },
            ))
            .on_action(cx.listener(
                move |this, _: &SubmitComposer, window, cx| {
                    if this.host.is_popup_open() {
                        this.confirm_popup_selection(None, window, cx);
                        return;
                    }
                    let editor = this.prompt.read(cx);
                    let draft = !editor.value().trim().is_empty()
                        || !editor.tokens().is_empty()
                        || !this.host.attachment_tray().is_empty();
                    if !draft {
                        return;
                    }
                    if this.state.legacy_standard_session {
                        cx.emit(ComposerEvent::Send);
                        return;
                    }
                    if !this.state.cloud_ready {
                        cx.emit(ComposerEvent::CloudNotReady);
                        return;
                    }
                    cx.emit(ComposerEvent::Send);
                },
            ))
            .px(self.theme.space(32.))
            .pb(self.theme.space(20.))
            .pt(self.theme.space(4.))
            .flex()
            .justify_center()
            .child(wrapped_card)
            .children(caret_popup)
            .children(snippet_popup)
            .children(token_tooltip)
    }
}

impl Render for ComposerView {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.chat_composer(self.running, window, cx)
    }
}
