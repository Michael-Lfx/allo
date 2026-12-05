//! Non-focus-stealing `@`/`/`/`$` caret completion popover, keybindings,
//! sliding highlight bar, and hover-animated `DrawnIcon` candidate rows.

use flowy_agent::ContextReference;
use flowy_ui as theme;
use flowy_ui::drawn_icon::{DrawnIcon, DrawnIconController, StrokeGlyph};
use gpui::{
    Anchor, Animation, AnimationExt, AnyElement, App, Context,
    EntityInputHandler as _, FontWeight, Global, Hsla, KeyBinding, Window,
    anchored, deferred, div, point, prelude::*, px,
};

use crate::composer::completion::mention_search::{
    BuiltinSlashAction, MentionCandidate, MentionCategory, MentionFilterTab,
    drillable_directory_text,
};
use crate::composer::state::{CompletionAcceptOutcome, ComposerEvent};
use crate::composer::view::ComposerView;
use crate::context_chips::ContextChipKind;
use crate::file_kind::{self, FileKind};

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupPrev;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupNext;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupConfirm;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupTabConfirm;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupCycleCategory;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPopupDismiss;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerPasteRaw;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerHistoryPrev;

#[derive(Clone, Debug, Default, PartialEq, Eq, gpui::Action)]
#[action(namespace = flowy_studio)]
pub struct ComposerHistoryNext;

#[derive(Default)]
struct ComposerKeybindingsInstalled;

impl Global for ComposerKeybindingsInstalled {}

/// Installs late `Some("ComposerPopupOpen > Input")`,
/// `Some("ComposerSnippetOpen > Input")`, and `Some("ComposerEditor > Input")`
/// keybindings so completion navigation and empty-box sent-prompt recall stay
/// strictly scoped to the composer editor without leaking into other inputs,
/// plus `Ctrl+Shift+V` raw paste.
pub fn install_composer_keybindings(cx: &mut App) {
    if cx.has_global::<ComposerKeybindingsInstalled>() {
        return;
    }
    cx.set_global(ComposerKeybindingsInstalled);
    let ctx = Some("ComposerPopupOpen > Input");
    let snippet_ctx = Some("ComposerSnippetOpen > Input");
    let editor_ctx = Some("ComposerEditor > Input");
    cx.bind_keys([
        KeyBinding::new("up", ComposerPopupPrev, ctx),
        KeyBinding::new("down", ComposerPopupNext, ctx),
        KeyBinding::new("enter", ComposerPopupConfirm, ctx),
        KeyBinding::new("tab", ComposerPopupTabConfirm, ctx),
        KeyBinding::new("ctrl-tab", ComposerPopupCycleCategory, ctx),
        KeyBinding::new("escape", ComposerPopupDismiss, ctx),
        KeyBinding::new("escape", ComposerPopupDismiss, snippet_ctx),
        KeyBinding::new("up", ComposerHistoryPrev, editor_ctx),
        KeyBinding::new("down", ComposerHistoryNext, editor_ctx),
        KeyBinding::new("ctrl-shift-v", ComposerPasteRaw, Some("Input")),
        KeyBinding::new("cmd-shift-v", ComposerPasteRaw, Some("Input")),
    ]);
}

const POPUP_ROW_H: f32 = 34.0;
const POPUP_HEADER_H: f32 = 22.0;
const POPUP_ROW_GAP: f32 = 2.0;
const POPUP_WIDTH: f32 = 336.0;
const POPUP_MAX_HEIGHT: f32 = 252.0;

impl ComposerView {
    pub(in crate::composer) fn current_highlight_top(&self) -> f32 {
        let rows = self.popup_row_tops();
        rows.get(self.host.mention_search().selected_index())
            .copied()
            .unwrap_or(0.0)
    }

    pub(in crate::composer) fn update_highlight_target(
        &mut self,
        prev_top: f32,
    ) {
        let next_top = self.current_highlight_top();
        if (next_top - self.highlight_target_top).abs() > 0.5 {
            self.highlight_prev_top = prev_top;
            self.highlight_target_top = next_top;
            self.highlight_anim_epoch =
                self.highlight_anim_epoch.wrapping_add(1);
        }
    }

    fn popup_row_tops(&self) -> Vec<f32> {
        let candidates = self.host.popup_candidates();
        let mut tops = Vec::with_capacity(candidates.len());
        let mut y = 0.0_f32;
        let mut last_category: Option<MentionCategory> = None;
        for item in candidates {
            if last_category != Some(item.category) {
                y += POPUP_HEADER_H;
                last_category = Some(item.category);
            }
            tops.push(y);
            y += POPUP_ROW_H + POPUP_ROW_GAP;
        }
        tops
    }

    pub(in crate::composer) fn confirm_popup_selection(
        &mut self,
        explicit_index: Option<usize>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(outcome) = self.host.accept_completion(
            explicit_index,
            &self.prompt,
            window,
            cx,
        ) else {
            cx.notify();
            return;
        };
        match outcome {
            CompletionAcceptOutcome::InsertedToken => {
                self.focus_prompt(window, cx);
                let content =
                    theme::RichTextarea::read_content(&self.prompt, cx);
                self.host.record_draft_edit(
                    &content,
                    self.state.active_quote.clone(),
                );
                self.schedule_debounced_draft_save(cx);
            }
            CompletionAcceptOutcome::FocusedExistingSkill(token_id) => {
                self.focus_prompt(window, cx);
                self.pulse_token(token_id);
                let content =
                    theme::RichTextarea::read_content(&self.prompt, cx);
                self.host.record_draft_edit(
                    &content,
                    self.state.active_quote.clone(),
                );
                self.schedule_debounced_draft_save(cx);
            }
            CompletionAcceptOutcome::SkillLimitReached => {
                self.focus_prompt(window, cx);
                cx.emit(ComposerEvent::SkillLimitReached);
            }
            CompletionAcceptOutcome::DeferredByEditor => {}
            CompletionAcceptOutcome::BuiltinAction(
                BuiltinSlashAction::NewTask,
            ) => {
                cx.emit(ComposerEvent::NewTask);
            }
            CompletionAcceptOutcome::BuiltinAction(
                BuiltinSlashAction::ClearDraft,
            ) => {
                self.suppress_programmatic_change = true;
                self.prompt.update(cx, |editor, cx| {
                    editor.set_value("", window, cx);
                });
                self.suppress_programmatic_change = false;
                self.host.clear_active_draft();
                self.host.flush_drafts();
            }
        }
        cx.notify();
    }

    fn sliding_selection_highlight(&self) -> AnyElement {
        let prev_top = self.highlight_prev_top;
        let target_top = self.highlight_target_top;
        let policy = self.theme.motion_policy();
        let bar = div()
            .absolute()
            .left_0()
            .right_0()
            .h(px(POPUP_ROW_H))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft());
        if theme::motion::travel_scale(policy) > 0.0
            && self.highlight_anim_epoch > 0
        {
            bar.with_animation(
                ("composer-popup-highlight", self.highlight_anim_epoch),
                Animation::new(theme::motion::FAST)
                    .with_easing(theme::motion::out_quint()),
                move |el, delta| {
                    let y = (target_top - prev_top).mul_add(delta, prev_top);
                    el.top(px(y))
                },
            )
            .into_any_element()
        } else {
            bar.top(px(target_top)).into_any_element()
        }
    }

    pub(in crate::composer) fn caret_completion_popover(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let caret_pos =
            theme::TextareaCaretAnchor::from_state_caret(&self.prompt, cx)
                .map_or_else(
                    || {
                        let bounds = self.prompt.read(cx).input_bounds();
                        point(bounds.origin.x, bounds.origin.y - px(6.))
                    },
                    |anchor| anchor.origin_above(px(6.)),
                );

        let show_guide = self.host.mention_search().show_bind_workspace_guide();
        let candidates = self.host.popup_candidates().to_vec();
        let selected_idx = self.host.mention_search().selected_index();
        let is_mention = self.host.is_mention_popup_open();
        let category_bar = is_mention.then(|| self.mention_category_bar(cx));

        let mut list_content = div().relative().w_full().flex().flex_col();

        if !candidates.is_empty() {
            list_content =
                list_content.child(self.sliding_selection_highlight());
        }

        let mut last_category: Option<MentionCategory> = None;
        for (idx, item) in candidates.iter().enumerate() {
            if last_category != Some(item.category) {
                last_category = Some(item.category);
                list_content = list_content.child(
                    div()
                        .h(px(POPUP_HEADER_H))
                        .px(self.theme.space(8.))
                        .flex()
                        .items_center()
                        .font(theme::ui_font())
                        .text_size(self.theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t(item.category.heading_i18n_key()),
                        )),
                );
            }
            list_content = list_content.child(self.popup_candidate_row(
                idx,
                item,
                idx == selected_idx,
                window,
                cx,
            ));
        }

        if candidates.is_empty() && !show_guide {
            list_content = list_content.child(
                div()
                    .px(self.theme.space(8.))
                    .py(px(8.))
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("composer.mention_empty"),
                    )),
            );
        }

        let mut scroll_body =
            theme::scroll_area("composer-caret-popover-scroll", &self.theme)
                .debug_selector(|| "composer-caret-popover-scroll".to_owned())
                .w_full()
                .max_h_viewport(px(POPUP_MAX_HEIGHT))
                .scrollbar_inset(px(6.))
                .viewport_style(|s| s.p(px(6.)).flex().flex_col().gap(px(4.)));

        if show_guide {
            scroll_body =
                scroll_body.child(self.bind_workspace_guide_row(window, cx));
        }

        scroll_body = scroll_body.child(list_content);

        let card = div()
            .id("composer-caret-popover")
            .debug_selector(|| "composer-caret-popover".to_owned())
            .occlude()
            .w(px(POPUP_WIDTH))
            .p_0()
            .overflow_hidden()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .shadow(self.composer_card_shadow(true))
            .when_some(category_bar, |card, bar| {
                card.child(bar).child(theme::h_divider(&self.theme))
            })
            .child(scroll_body);

        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .position(caret_pos)
                .snap_to_window_with_margin(px(8.))
                .child(card),
        )
        .into_any_element()
    }

    pub(in crate::composer) fn handle_popup_tab(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let has_ime = self.prompt.update(cx, |editor, cx| {
            editor.marked_text_range(window, cx).is_some()
        });
        if has_ime {
            return;
        }
        self.suppress_programmatic_change = true;
        let drilled =
            self.host
                .drill_down_selected_directory(&self.prompt, window, cx);
        self.suppress_programmatic_change = false;
        if drilled {
            let prompt = self.prompt.clone();
            self.handle_prompt_change(&prompt, cx);
            cx.notify();
            return;
        }
        self.confirm_popup_selection(None, window, cx);
    }

    fn mention_category_bar(&self, cx: &Context<'_, Self>) -> AnyElement {
        let active_tab = self.host.mention_search().filter_tab();
        let tabs =
            MentionFilterTab::visible_tabs(!self.state.knowledge.is_empty());
        let soft = self.theme.soft();
        let ink = self.theme.ink();
        let active_bg = self.theme.status_active_bg();
        let active_fg = self.theme.status_active();
        let muted = self.theme.muted();
        let mut bar = div()
            .id("composer-mention-category-bar")
            .debug_selector(|| "composer-mention-category-bar".to_owned())
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(4.));
        for (idx, &tab) in tabs.iter().enumerate() {
            let is_active = tab == active_tab;
            let key_slug = match tab {
                MentionFilterTab::All => "all",
                MentionFilterTab::Files => "files",
                MentionFilterTab::Deliverables => "deliverables",
                MentionFilterTab::Threads => "threads",
                MentionFilterTab::Knowledge => "knowledge",
            };
            bar = bar.child(
                div()
                    .id(("composer-mention-tab", idx as u64))
                    .debug_selector(move || {
                        format!("composer-mention-tab-{key_slug}")
                    })
                    .px(px(7.))
                    .py(px(2.))
                    .rounded(self.theme.radius_pill())
                    .cursor_pointer()
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .when(is_active, |el| {
                        el.bg(active_bg)
                            .text_color(active_fg)
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!is_active, |el| {
                        el.text_color(muted)
                            .hover(move |s| s.bg(soft).text_color(ink))
                    })
                    .child(self.t(tab.label_i18n_key()))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            let prev = this.current_highlight_top();
                            this.host.set_popup_filter_tab(tab);
                            this.update_highlight_target(prev);
                            cx.notify();
                        }),
                    ),
            );
        }
        bar.into_any_element()
    }

    fn bind_workspace_guide_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let guide_label = self.t("composer.mention_bind_workspace_guide");
        let hover_bg = self.theme.soft();
        let policy = self.theme.motion_policy();
        let icon_ctrl = DrawnIconController::use_for(
            "composer-mention-bind-guide-icon",
            window,
            cx,
        );
        let hover_ctrl = icon_ctrl.clone();
        div()
            .id("composer-mention-bind-workspace-guide")
            .debug_selector(|| {
                "composer-mention-bind-workspace-guide".to_owned()
            })
            .w_full()
            .px(self.theme.space(8.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.status_active_bg())
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_hover(move |hovered, _, cx| {
                hover_ctrl.set_hovered(*hovered, cx);
            })
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                DrawnIcon::new(
                    "composer-mention-bind-guide-icon",
                    StrokeGlyph::FolderOpen,
                )
                .size(px(13.))
                .color(self.theme.status_active())
                .policy(policy)
                .controller(icon_ctrl),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.status_active())
                    .child(guide_label),
            )
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.host.close_popup();
                    cx.emit(ComposerEvent::WorkspaceMenu);
                    cx.notify();
                }),
            )
    }

    fn popup_candidate_row(
        &self,
        index: usize,
        item: &MentionCandidate,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let policy = self.theme.motion_policy();
        let (leading_icon, hover_ctrl) = if let Some((glyph, icon_color)) =
            self.candidate_glyph(item)
        {
            let icon_id = ("composer-popup-row-icon", index as u64);
            let icon_ctrl = DrawnIconController::use_for(icon_id, window, cx);
            let hover_ctrl = icon_ctrl.clone();
            (
                DrawnIcon::new(icon_id, glyph)
                    .size(px(13.))
                    .color(icon_color)
                    .policy(policy)
                    .controller(icon_ctrl)
                    .into_any_element(),
                Some(hover_ctrl),
            )
        } else {
            (
                theme::icons::book()
                    .size(px(13.))
                    .flex_none()
                    .text_color(self.theme.status_active())
                    .into_any_element(),
                None,
            )
        };
        let subtitle = if selected
            && self.host.active_trigger_kind().is_some_and(|kind| {
                drillable_directory_text(kind, item).is_some()
            }) {
            Some(self.t("composer.mention_dir_drill_hint"))
        } else {
            item.subtitle.clone()
        };
        let title_el = div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .font(theme::ui_font())
            .text_size(self.theme.helper_size())
            .when(selected, |el| el.font_weight(FontWeight::MEDIUM))
            .text_color(self.theme.ink())
            .child(item.title.clone());
        let has_hint = item.hint.is_some();
        let primary_col: AnyElement = if let Some(hint) = item.hint.clone() {
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(title_el.flex_shrink(1.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.0)
                        .max_w(px(96.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(theme::mono_font())
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(hint),
                )
                .into_any_element()
        } else {
            title_el.flex_1().into_any_element()
        };
        div()
            .id(("composer-popup-row", index as u64))
            .debug_selector(move || format!("composer-popup-row-{index}"))
            .w_full()
            .h(px(POPUP_ROW_H))
            .mb(px(POPUP_ROW_GAP))
            .px(self.theme.space(8.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(leading_icon)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(primary_col)
                    .when_some(subtitle, |row, sub| {
                        row.child(
                            div()
                                .max_w(px(if has_hint { 108. } else { 132. }))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font(theme::ui_font())
                                .text_size(self.theme.caption_size())
                                .text_color(self.theme.muted())
                                .child(sub),
                        )
                    }),
            )
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if let Some(ctrl) = &hover_ctrl {
                    ctrl.set_hovered(*hovered, cx);
                }
                if *hovered {
                    let prev = this.current_highlight_top();
                    this.host.select_popup_index(index);
                    this.update_highlight_target(prev);
                    cx.notify();
                }
            }))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.confirm_popup_selection(Some(index), window, cx);
                }),
            )
    }

    fn candidate_glyph(
        &self,
        item: &MentionCandidate,
    ) -> Option<(StrokeGlyph, Hsla)> {
        let is_sheet = matches!(
            file_kind::from_path(&item.title),
            Some(FileKind::Spreadsheet)
        );
        match item.token_kind {
            ContextChipKind::Skill => {
                Some((StrokeGlyph::Sparkles, self.theme.status_active().into()))
            }
            ContextChipKind::WorkspaceFile => {
                let is_dir = matches!(
                    item.reference,
                    Some(ContextReference::WorkspaceFile { is_dir: true, .. })
                );
                let glyph = if is_dir {
                    StrokeGlyph::FolderOpen
                } else if is_sheet {
                    StrokeGlyph::Table
                } else {
                    StrokeGlyph::FileText
                };
                Some((glyph, self.theme.status_active().into()))
            }
            ContextChipKind::DeliverableArtifact => Some((
                if is_sheet {
                    StrokeGlyph::Table
                } else {
                    StrokeGlyph::FileText
                },
                self.theme.status_verified().into(),
            )),
            ContextChipKind::ConversationThread => {
                Some((StrokeGlyph::MessageSquare, self.theme.muted().into()))
            }
            ContextChipKind::ExternalUrl => {
                Some((StrokeGlyph::Link2, self.theme.status_active().into()))
            }
            ContextChipKind::PastedSnippet => Some((
                StrokeGlyph::FileText,
                self.theme.status_attention().into(),
            )),
            ContextChipKind::ConnectorResource => {
                Some((StrokeGlyph::Plug, self.theme.muted().into()))
            }
            ContextChipKind::KnowledgeEntry => None,
        }
    }
}
