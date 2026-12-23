//! `ComposerView`: unified Home/Chat composer card, regular flex toolbar,
//! focus elevation, `soft_wrap_spring` height, `send_launch`, `home_to_chat_flip`,
//! and popover mounting.

use flowy_agent::Model;
use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{
    Anchor, Bounds, BoxShadow, Context, Edges, Entity, EntityInputHandler as _,
    EventEmitter, ExternalPaths, Focusable as _, Pixels, Render, Subscription,
    Task, Window, anchored, deferred, div, point, prelude::*, px,
};
use gpui_kit::base::input::{
    Copy as EditorCopy, Cut as EditorCut, Enter as EditorEnter,
    Escape as EditorEscape, InputEvent, MoveDown as EditorMoveDown,
    MoveUp as EditorMoveUp, Paste as EditorPaste, TextareaState,
};

use crate::banners::{
    home_draft_recovery_banner, legacy_handoff_banner, queued_followups_banner,
    quote_banner, revision_banner,
};
use crate::completion::popover::{
    ComposerHistoryNext, ComposerHistoryPrev, ComposerPasteRaw,
    ComposerPopupConfirm, ComposerPopupCycleCategory, ComposerPopupDismiss,
    ComposerPopupNext, ComposerPopupPrev, ComposerPopupTabConfirm,
    install_composer_keybindings,
};
use crate::input::auto_link_detector::LinkConversionTrigger;
use crate::input::paste_drop::SnippetPreviewState;
use crate::media::ImageThumbnailCache;
use crate::memory_preview::memory_preview_strip;
use crate::state::{
    ComposerEvent, ComposerHost, ComposerSurfaceMode, ComposerViewState,
};

/// Shared maximum stage width matching Studio's Home hero, starters, and chat stream.
const COMPOSER_STAGE_MAX_W: f32 = 760.;

/// Enter pressed while the composer owns focus.
#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct SubmitComposer;

/// Unified Home/Chat composer view owning `ComposerHost` while the chat feed
/// stays cached.
pub struct ComposerView {
    pub(crate) ui: theme::UiContext,
    pub(crate) theme: theme::ResolvedTheme,
    pub(crate) prompt: Entity<TextareaState>,
    pub(crate) thumbnails: Entity<ImageThumbnailCache>,
    pub(crate) i18n: I18n,
    pub(crate) host: ComposerHost,
    pub(crate) state: ComposerViewState,
    pub(crate) running: bool,
    pub(crate) highlight_prev_top: f32,
    pub(crate) highlight_target_top: f32,
    pub(crate) highlight_anim_epoch: u64,
    pub(crate) suppress_programmatic_change: bool,
    pub(crate) pending_paste_linkify: bool,
    pub(crate) pending_linkify_retry: Option<LinkConversionTrigger>,
    pub(crate) hovered_token_tip: Option<(String, String, Bounds<Pixels>)>,
    pub(crate) pulsed_token: Option<(String, u64)>,
    pub(crate) token_pulse_epoch: u64,
    pub(crate) active_snippet_preview: Option<SnippetPreviewState>,
    pub(crate) history_recall_index: Option<usize>,
    pub(crate) draft_save_task: Option<Task<()>>,
    pub(crate) mention_search_task: Option<Task<()>>,
    _theme_sub: Subscription,
    thumbnails_sub: Subscription,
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

impl EventEmitter<ComposerEvent> for ComposerView {}

impl ComposerView {
    pub fn new(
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
                        composer.handle_prompt_blur(&prompt_entity, cx);
                    }
                    InputEvent::Focus | InputEvent::PressEnter { .. } => {}
                }
                cx.notify();
            },
        );
        let thumbnails = cx.new(|_| ImageThumbnailCache::new());
        let thumbnails_sub = cx.observe(&thumbnails, |_, _, cx| cx.notify());
        let initial_state = ComposerViewState::initial(model);
        Self {
            ui,
            theme,
            prompt,
            thumbnails,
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
            history_recall_index: None,
            draft_save_task: None,
            mention_search_task: None,
            _theme_sub: theme_sub,
            thumbnails_sub,
            _prompt_sub: prompt_sub,
        }
    }

    /// Binds a shared [`ImageThumbnailCache`] owned by `StudioPanel` so the
    /// composer tray and chat feed reuse decoded GPU thumbnails.
    pub fn share_thumbnail_cache(
        &mut self,
        cache: Entity<ImageThumbnailCache>,
        cx: &mut Context<'_, Self>,
    ) {
        self.thumbnails_sub = cx.observe(&cache, |_, _, cx| cx.notify());
        self.thumbnails = cache;
        cx.notify();
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn is_running(&self) -> bool {
        self.running
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub const fn host(&self) -> &ComposerHost {
        &self.host
    }

    #[cfg(any(test, feature = "test-support"))]
    pub const fn host_mut(&mut self) -> &mut ComposerHost {
        &mut self.host
    }

    #[must_use]
    pub fn mounted_skill_ids(&self, cx: &gpui::App) -> Vec<String> {
        self.host.mounted_skill_ids(self.prompt.read(cx).tokens())
    }

    /// Synchronizes the composer's surface mode and active draft key eagerly
    /// on session or surface transitions (before the next `render` pass).
    pub fn sync_draft_context(
        &mut self,
        mode: ComposerSurfaceMode,
        active_session_id: Option<&str>,
    ) {
        self.host.sync_surface_mode(mode, active_session_id);
    }

    #[must_use]
    pub fn workspace_picker_anchor(&self) -> Option<&'static str> {
        self.state.show_workspace_picker.then_some(
            if self.state.workspace_full_path.is_some() {
                "composer-workspace-trigger"
            } else {
                "composer-add-trigger"
            },
        )
    }

    pub fn sync_state(
        &mut self,
        next: ComposerViewState,
        cx: &mut Context<'_, Self>,
    ) {
        if self.state != next {
            if self.state.active_session_id != next.active_session_id
                || self.state.surface_mode != next.surface_mode
                || self.state.sent_prompt_history != next.sent_prompt_history
                || (self.state.active_quote != next.active_quote
                    && next.active_quote.is_some())
            {
                self.history_recall_index = None;
            }
            self.host.sync_surface_mode(
                next.surface_mode,
                next.active_session_id.as_deref(),
            );
            self.running = next.running;
            self.state = next;
            if self.host.is_mention_popup_open() {
                let prev = self.current_highlight_top();
                self.host.clamp_popup_filter_tab(
                    !self.state.knowledge.is_empty(),
                    !self.state.opuses.is_empty(),
                );
                self.update_highlight_target(prev);
            }
            cx.notify();
        }
    }

    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    pub(crate) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    fn measured_editor_height_px(
        &self,
        prompt_value: &str,
        cx: &Context<'_, Self>,
    ) -> f32 {
        let editor = self.prompt.read(cx);
        if prompt_value.is_empty() && editor.tokens().is_empty() {
            return flowy_ui::motion::COMPOSER_MIN_HEIGHT;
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
            flowy_ui::motion::COMPOSER_MIN_HEIGHT,
            flowy_ui::motion::COMPOSER_MAX_HEIGHT,
        )
    }

    pub(crate) fn composer_card_shadow(&self, focused: bool) -> Vec<BoxShadow> {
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
        let workspace_el = self
            .state
            .workspace_full_path
            .as_deref()
            .filter(|_| self.state.show_workspace_picker)
            .map(|full| {
                self.workspace_picker_trigger(full, window, cx)
                    .into_any_element()
            });
        let popup_open = self.host.is_popup_open();

        let token_handlers = self.build_token_handlers(cx);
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

        let editor_shell = flowy_ui::motion::soft_wrap_spring(
            "composer-soft-wrap",
            target_height_px,
            policy,
            rich_editor,
        );

        let drag_ring = self.theme.focus_ring();
        let drag_bg = self.theme.status_active_bg();
        let tray_el = self.attachment_tray_strip(window, cx);
        let memory_preview_el = memory_preview_strip(
            self.host.memory_preview().entries(),
            self.state.memory_preview_notice,
            self.theme,
            &self.i18n,
            {
                let view = cx.entity().downgrade();
                std::rc::Rc::new(move |item_id, _, cx| {
                    let id = item_id.to_owned();
                    let _ = view.update(cx, |_, cx| {
                        cx.emit(ComposerEvent::RemoveMemoryPreview(id));
                    });
                })
            },
            {
                let view = cx.entity().downgrade();
                std::rc::Rc::new(move |_, cx| {
                    let _ = view.update(cx, |_, cx| {
                        cx.emit(ComposerEvent::DismissMemoryPreviewNotice);
                    });
                })
            },
            (self.state.show_send_with_memory
                && !self.host.memory_preview().entries().is_empty())
            .then(|| {
                let disabled = self.state.running
                    || self.state.submission_pending
                    || !self.state.cloud_ready;
                let view = cx.entity().downgrade();
                let cb: crate::memory_preview::OnSendWithMemory =
                    std::rc::Rc::new(move |_, cx| {
                        let _ = view.update(cx, |_, cx| {
                            cx.emit(ComposerEvent::SendWithMemory);
                        });
                    });
                (disabled, cb)
            }),
        );
        let quote_preview_thumb = self
            .state
            .active_quote
            .as_ref()
            .and_then(|q| q.preview_image.as_deref())
            .filter(|p| crate::media::supports_raster_thumbnail(p, ""))
            .map(|p| {
                self.thumbnails
                    .update(cx, |cache, cx| cache.request_thumbnail(p, cx))
            });
        let chat = self.state.surface_mode == ComposerSurfaceMode::ActiveChat;
        let card = div()
            .id("composer-card")
            .debug_selector(|| "composer-card".to_owned())
            .flex_1()
            .min_w_0()
            .max_w(px(COMPOSER_STAGE_MAX_W))
            .rounded(if chat {
                self.theme.radius_composer() + px(2.)
            } else {
                self.theme.radius_composer()
            })
            .border_1()
            .border_color(if chat {
                if editor_focused {
                    self.theme.control_border()
                } else {
                    self.theme.control_border().opacity(0.65)
                }
            } else if editor_focused {
                self.theme.focus_ring()
            } else {
                self.theme.control_border()
            })
            .bg(self.theme.card())
            .shadow(if chat {
                vec![BoxShadow {
                    color: self
                        .theme
                        .ink()
                        .opacity(if self.theme.dark { 0.18 } else { 0.06 })
                        .into(),
                    offset: point(px(0.), px(3.)),
                    blur_radius: px(18.),
                    spread_radius: px(-3.),
                    inset: false,
                }]
            } else {
                self.composer_card_shadow(editor_focused)
            })
            .when(chat, InteractiveElement::occlude)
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
                    quote_preview_thumb,
                    self.theme,
                    &self.i18n,
                    cx.listener(|_, _, _, cx| {
                        cx.emit(ComposerEvent::ClearQuote);
                    }),
                ))
            })
            .when(
                self.state.surface_mode == ComposerSurfaceMode::ActiveChat
                    && !self.state.queued_followups.is_empty(),
                |card| {
                    let has_ime = self.prompt.update(cx, |editor, cx| {
                        editor.marked_text_range(window, cx).is_some()
                    });
                    let can_pull_back = !self.state.submission_pending
                        && self.is_editor_empty(cx)
                        && self.state.active_quote.is_none()
                        && self.state.revision_target.is_none()
                        && !has_ime;
                    let view = cx.entity().downgrade();
                    let view_cancel = view.clone();
                    let view_reconfirm = view.clone();
                    card.child(queued_followups_banner(
                        &self.state.queued_followups,
                        can_pull_back,
                        self.theme,
                        &self.i18n,
                        move |sub_id, _, cx| {
                            let id = sub_id.to_owned();
                            let _ = view.update(cx, |_, cx| {
                                cx.emit(ComposerEvent::PullBackQueuedFollowup(
                                    id,
                                ));
                            });
                        },
                        move |sub_id, _, cx| {
                            let id = sub_id.to_owned();
                            let _ = view_cancel.update(cx, |_, cx| {
                                cx.emit(ComposerEvent::CancelQueuedFollowup(
                                    id,
                                ));
                            });
                        },
                        move |sub_id, _, cx| {
                            let id = sub_id.to_owned();
                            let _ = view_reconfirm.update(cx, |_, cx| {
                                cx.emit(
                                    ComposerEvent::ReconfirmQueuedFollowup(id),
                                );
                            });
                        },
                    ))
                },
            )
            .children(tray_el)
            .children(memory_preview_el)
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
                            .children(self.permission_selector(cx))
                            .children(workspace_el),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(self.model_selector(cx))
                            .children(
                                self.vision_unsupported_indicator(window, cx),
                            )
                            .children(self.context_ring_trigger(window, cx))
                            .child(
                                self.composer_submit(running, has_draft, cx),
                            ),
                    ),
            );

        let wrapped_card = if self.host.surface_flip_epoch() > 0 {
            flowy_ui::motion::home_to_chat_flip(
                ("composer-surface-flip", self.host.surface_flip_epoch()),
                36.0,
                policy,
                card,
            )
        } else {
            card.into_any_element()
        };

        let caret_popup = popup_open.then(|| self.caret_completion_popover(cx));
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
                |this, _: &ComposerHistoryPrev, window, cx| {
                    this.handle_history_recall(-1, window, cx);
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerHistoryNext, window, cx| {
                    this.handle_history_recall(1, window, cx);
                },
            ))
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
                        this.handle_popup_tab(window, cx);
                    } else {
                        window.focus_next(cx);
                    }
                },
            ))
            .on_action(cx.listener(
                |this, _: &ComposerPopupCycleCategory, _, cx| {
                    if this.host.is_mention_popup_open() {
                        let prev = this.current_highlight_top();
                        this.host.cycle_popup_filter_tab(
                            !this.state.knowledge.is_empty(),
                            !this.state.opuses.is_empty(),
                        );
                        this.update_highlight_target(prev);
                        cx.notify();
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
                    let has_ime = this.prompt.update(cx, |editor, cx| {
                        editor.marked_text_range(window, cx).is_some()
                    });
                    if has_ime {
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
