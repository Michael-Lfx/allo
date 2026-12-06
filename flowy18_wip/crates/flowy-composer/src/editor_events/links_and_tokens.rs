//! `ComposerView` L1 link-pill conversion & deferred retry, canonical inline
//! token clipboard copy/cut, and `RichTextarea` token render/click/hover
//! handler wiring.

use flowy_ui as theme;
use gpui::{
    ClipboardItem, Context, EntityInputHandler as _, IntoElement as _, Window,
};

use crate::context_chips::ContextChipAction;
use crate::input::auto_link_detector::{
    LinkConversionTrigger, plan_link_pills,
};
use crate::input::inline_tokens::{
    render_composer_token, resolve_token_click, resolve_token_tooltip,
};
use crate::persistence::submission_compiler::serialize_selection_for_clipboard;
use crate::state::ComposerEvent;
use crate::view::ComposerView;

impl ComposerView {
    pub(crate) fn pulse_token(&mut self, token_id: String) {
        self.token_pulse_epoch = self.token_pulse_epoch.wrapping_add(1);
        self.pulsed_token = Some((token_id, self.token_pulse_epoch));
    }

    pub(crate) fn apply_link_pills(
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

    pub(crate) fn handle_canonical_clipboard(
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

    pub(crate) fn build_token_handlers(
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
                    flowy_ui::motion::token_revive(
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
