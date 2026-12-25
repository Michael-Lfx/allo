//! Rich sent user message bubble: clickable quote strip, `context_chips` row
//! (zero nested `Role::Button`), shared async thumbnail grid, non-image file
//! chips, clean body/copy, and structured re-quote.

use flowy_agent::{AttachmentReference, ContextReference, PromptSubmission};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::{
    BubbleChipActivated, ChatFeed, FeedNotice, PreviewLocalFile, QuoteMessage,
};
use crate::context_chips::{
    ContextChipAction, ContextChipKind, ContextChipStyle,
    context_reference_chip_parts, render_context_chip,
};
use crate::file_kind;
use crate::media::{
    ThumbnailGridItem, ThumbnailState, format_attachment_size,
    is_image_attachment, render_thumbnail_grid, supports_raster_thumbnail,
};
use crate::quote::{
    ActiveQuote, build_quote_from_user_line, clean_user_message_body,
    split_quoted_prompt,
};

enum ChipTarget {
    Act(ContextChipAction),
    Snip(Option<std::path::PathBuf>),
}

fn ref_target(r: &ContextReference) -> Option<ChipTarget> {
    use ContextChipAction as A;
    use ContextReference as R;
    Some(match r {
        R::WorkspaceFile { path, .. } => {
            ChipTarget::Act(A::RevealWorkspaceFile(path.clone()))
        }
        R::DeliverableArtifact { artifact_id, .. } => {
            ChipTarget::Act(A::PreviewArtifact(artifact_id.clone()))
        }
        R::ConversationThread { session_id, .. } => {
            ChipTarget::Act(A::OpenConversation(session_id.clone()))
        }
        R::ExternalUrl { url, .. } => {
            ChipTarget::Act(A::OpenExternalUrl(url.clone()))
        }
        R::PastedSnippet { staged_path, .. } => {
            ChipTarget::Snip(staged_path.clone())
        }
        R::ConnectorResource { .. }
        | R::KnowledgeEntry { .. }
        | R::Opus { .. } => return None,
    })
}

fn trunc() -> gpui::Div {
    div()
        .min_w_0()
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
}

fn wrap_row(sel: &'static str, gap: f32) -> gpui::Div {
    div()
        .debug_selector(move || sel.to_owned())
        .w_full()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(gap))
}

fn pill_btn(
    id: (&'static str, u64),
    label: String,
    sel: String,
    t: theme::ResolvedTheme,
) -> theme::InteractiveDiv {
    let (hbg, hbd) = (t.hover_bg(), t.focus_ring());
    theme::interactive(id, label, &t)
        .debug_selector(move || sel)
        .px(px(8.))
        .py(px(4.))
        .rounded(t.radius_control())
        .border_1()
        .border_color(t.hairline())
        .cursor_pointer()
        .hover(move |s| s.bg(hbg).border_color(hbd))
        .flex()
        .items_center()
}

impl ChatFeed {
    pub(super) fn user_bubble(
        &self,
        index: usize,
        text: &str,
        message_id: Option<&str>,
        submission: Option<&PromptSubmission>,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let row_id = self.row_ids[index];
        let hover_group = SharedString::from(format!("msg-hover-{row_id}"));
        let clean = clean_user_message_body(text, submission);
        let quote_payload =
            QuoteMessage::from_active_quote(build_quote_from_user_line(
                text, message_id, submission, &self.i18n,
            ));
        let copy = if clean.is_empty() {
            quote_payload.text.clone()
        } else {
            clean.clone()
        };
        let origin_pills = self.origin_attention_pills(index, row_id, cx);

        let status = self.question_status_badge(index, row_id, cx);
        let card = div()
            .debug_selector(|| "chat-user-bubble".to_owned())
            .flex_shrink(1.)
            .min_w_0()
            .max_w(px(560.))
            .px(t.space(16.))
            .py(t.space(8.) + px(2.))
            .rounded(t.modal_radius())
            .rounded_br(t.radius_control())
            .bg(t.user_bubble())
            .flex()
            .flex_col()
            .gap(px(6.))
            .children(
                submission
                    .and_then(|s| s.quote.as_ref())
                    .map(ActiveQuote::from_prompt_quote)
                    .or_else(|| split_quoted_prompt(text).0)
                    .map(|q| self.user_quote_strip(row_id, q, cx)),
            )
            .children(
                submission.and_then(|s| self.user_chips_row(row_id, s, cx)),
            )
            .children(
                submission
                    .map(|s| self.user_attachments(row_id, s, cx))
                    .into_iter()
                    .flatten(),
            )
            .when(!clean.is_empty(), |b| {
                b.child(
                    div()
                        .debug_selector(|| "chat-user-body".to_owned())
                        .min_w_0()
                        .text_size(t.body_size())
                        .line_height(t.multiline_line_height())
                        .font_weight(FontWeight::NORMAL)
                        .text_color(t.message_ink())
                        .whitespace_normal()
                        .child(crate::selectable::label(clean)),
                )
            });

        let message = div()
            .id(("chat-user", row_id))
            .group(hover_group.clone())
            .w_full()
            .pt(t.space(4.))
            .flex()
            .flex_col()
            .items_end()
            .gap(t.space(4.))
            .child(
                div()
                    .max_w_full()
                    .min_w_0()
                    .flex()
                    .justify_end()
                    .child(self.wrap_quote_highlight(row_id, card, cx)),
            )
            .when(!origin_pills.is_empty(), |c| {
                c.child(
                    div()
                        .max_w_full()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(6.))
                        .children(origin_pills),
                )
            })
            .child(self.bubble_action_bar(
                row_id,
                hover_group,
                copy,
                quote_payload,
                true,
                cx,
            ));
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(message)
            .when_some(status, gpui::ParentElement::child)
            .into_any_element()
    }

    fn user_quote_strip(
        &self,
        row_id: u64,
        quote: ActiveQuote,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let hint = self.t("chat.quote_jump");
        let a11y = if quote.excerpt.is_empty() {
            hint
        } else {
            format!("{hint} \u{00b7} {}", quote.excerpt)
        };
        let (target_id, fallback) =
            (quote.source_message_id, quote.excerpt.clone());
        let badge = quote
            .attachment_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);

        pill_btn(
            ("chat-user-quote-preview", row_id),
            a11y,
            "chat-user-quote-preview".to_owned(),
            t,
        )
        .max_w_full()
        .min_w_0()
        .gap(px(5.))
        .font(theme::ui_font())
        .text_size(t.helper_size())
        .text_color(t.muted())
        .child(
            theme::icons::quote()
                .size(px(11.))
                .flex_none()
                .text_color(t.muted()),
        )
        .child(
            div()
                .flex_none()
                .child(format!("{}:", self.t("chat.quoted_label"))),
        )
        .child(trunc().flex_shrink(1.).child(quote.excerpt))
        .when_some(badge, |strip, sum| {
            strip.child(
                div()
                    .debug_selector(|| "chat-user-quote-summary".to_owned())
                    .flex_none()
                    .px(px(5.))
                    .py(px(1.))
                    .rounded(t.radius_pill())
                    .border_1()
                    .border_color(t.hairline())
                    .bg(t.card())
                    .text_size(t.caption_size())
                    .text_color(t.muted())
                    .child(sum),
            )
        })
        .on_click(cx.listener(move |feed, _, _, cx| {
            feed.focus_quoted_message(
                Some(row_id),
                target_id.as_deref(),
                &fallback,
                cx,
            );
        }))
        .into_any_element()
    }

    fn user_chips_row(
        &self,
        row_id: u64,
        sub: &PromptSubmission,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        if sub.skills.is_empty() && sub.references.is_empty() {
            return None;
        }
        let t = self.theme;
        let style = ContextChipStyle::bubble_chip(t);
        let skills = sub.skills.iter().map(|s| {
            let l = if s.display_label.trim().is_empty() {
                s.skill_id.clone()
            } else {
                s.display_label.clone()
            };
            let pill = render_context_chip(
                ContextChipKind::Skill,
                false,
                None,
                l.clone().into(),
                style,
                t,
            );
            (
                l,
                pill,
                Some(ChipTarget::Act(ContextChipAction::InspectSkill(
                    s.skill_id.clone(),
                ))),
            )
        });
        let refs = sub.references.iter().map(|r| {
            let (kind, is_dir, path) = context_reference_chip_parts(r);
            let l = match r {
                ContextReference::PastedSnippet { line_count, .. }
                    if *line_count > 0 =>
                {
                    format!(
                        "{} ({line_count})",
                        self.t("composer.pasted_label")
                    )
                }
                ContextReference::PastedSnippet { .. } => {
                    self.t("composer.pasted_label")
                }
                _ => r.summary_label(),
            };
            let pill = render_context_chip(
                kind,
                is_dir,
                path.as_deref(),
                l.clone().into(),
                style,
                t,
            );
            (l, pill, ref_target(r))
        });

        let chips =
            skills
                .chain(refs)
                .enumerate()
                .map(|(i, (label, pill, target))| {
                    let idx = i as u64;
                    let Some(target) = target else {
                        return pill
                            .debug_selector(move || {
                                format!("chat-user-chip-{idx}")
                            })
                            .into_any_element();
                    };
                    theme::interactive(
                        ("chat-user-chip", row_id * 128 + idx),
                        label,
                        &t,
                    )
                    .debug_selector(move || format!("chat-user-chip-{idx}"))
                    .rounded(style.corner_radius)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.9))
                    .child(pill)
                    .on_click(cx.listener(move |_, _, _, cx| match &target {
                        ChipTarget::Act(a) => {
                            cx.emit(BubbleChipActivated(a.clone()));
                        }
                        ChipTarget::Snip(Some(p)) => cx.emit(PreviewLocalFile(
                            crate::panel::LocalFilePreviewRequest {
                                path: p.to_string_lossy().into_owned(),
                                display_name: None,
                                allow_send_to_composer: false,
                            },
                        )),
                        ChipTarget::Snip(None) => cx.emit(FeedNotice(
                            "chat.pasted_snippet_unavailable",
                        )),
                    }))
                    .into_any_element()
                });
        Some(
            wrap_row("chat-user-context-chips", 5.)
                .children(chips)
                .into_any_element(),
        )
    }

    fn user_attachments(
        &self,
        row_id: u64,
        sub: &PromptSubmission,
        cx: &mut Context<'_, Self>,
    ) -> Vec<AnyElement> {
        if sub.attachments.is_empty() {
            return Vec::new();
        }
        let t = self.theme;
        let (images, files): (
            Vec<&AttachmentReference>,
            Vec<&AttachmentReference>,
        ) = sub.attachments.iter().partition(|a| is_image_attachment(a));
        let prefix = self.t("library.preview");
        let mut out = Vec::with_capacity(2);

        if !images.is_empty() {
            let unavail: SharedString =
                self.t("chat.attachment_missing").into();
            let items = images
                .into_iter()
                .map(|a| {
                    let state = if supports_raster_thumbnail(&a.path, &a.mime) {
                        self.thumbnails.update(cx, |c, cx| {
                            c.request_thumbnail(&a.path, cx)
                        })
                    } else if crate::ports::has_unc_or_device_prefix(
                        &a.path.to_string_lossy(),
                    ) {
                        ThumbnailState::Unavailable
                    } else {
                        ThumbnailState::Placeholder
                    };
                    ThumbnailGridItem {
                        path: a.path.clone(),
                        display_name: a.display_name.clone().into(),
                        aria_label: format!("{prefix}: {}", a.display_name)
                            .into(),
                        unavailable_label: unavail.clone(),
                        state,
                    }
                })
                .collect();
            let weak = cx.weak_entity();
            out.push(render_thumbnail_grid(
                format!("chat-user-media-{row_id}").into(),
                items,
                t,
                move |p, display_name, _, cx| {
                    let _ = weak.update(cx, |_, cx| {
                        cx.emit(PreviewLocalFile(
                            crate::panel::LocalFilePreviewRequest {
                                path: p.to_string_lossy().into_owned(),
                                display_name: Some(display_name.to_string()),
                                allow_send_to_composer: true,
                            },
                        ));
                    });
                },
            ));
        }

        if !files.is_empty() {
            let chips = files.into_iter().enumerate().map(|(idx, a)| {
                let path_str = a.path.to_string_lossy().into_owned();
                let display_name = a.display_name.clone();
                let icon = file_kind::from_path(&a.display_name).map_or_else(
                    || {
                        theme::icons::file_text()
                            .size(px(12.))
                            .text_color(t.status_active())
                            .into_any_element()
                    },
                    |k| {
                        flowy_library::file_kind_icon(k)
                            .size(px(12.))
                            .into_any_element()
                    },
                );
                pill_btn(
                    ("chat-user-att", row_id * 64 + idx as u64),
                    format!("{prefix}: {}", a.display_name),
                    format!("chat-user-attachment-{idx}"),
                    t,
                )
                .max_w(px(240.))
                .bg(t.card())
                .gap(px(6.))
                .child(div().flex_none().child(icon))
                .child(
                    trunc()
                        .flex_1()
                        .font(theme::ui_font())
                        .text_size(t.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.ink())
                        .child(a.display_name.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .font(theme::ui_font())
                        .text_size(t.caption_size())
                        .text_color(t.muted())
                        .child(format_attachment_size(a.byte_len)),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(PreviewLocalFile(
                        crate::panel::LocalFilePreviewRequest {
                            path: path_str.clone(),
                            display_name: Some(display_name.clone()),
                            allow_send_to_composer: true,
                        },
                    ));
                }))
                .into_any_element()
            });
            out.push(
                wrap_row("chat-user-attachments", 6.)
                    .children(chips)
                    .into_any_element(),
            );
        }
        out
    }
}
