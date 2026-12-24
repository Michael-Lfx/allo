//! Interactive disambiguation decision card (`PendingCard::Disambiguation`).

use std::sync::Arc;

use flowy_agent::{CardSelection, DisambiguationOption};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, prelude::*, px};

use super::{
    PendingCardAction, PendingCardActionHandler, PendingCardsSlotProps,
    clamp_chars, pending_card_shell, stable_card_hash,
};

pub(super) struct DisambiguationCardInput<'a> {
    pub(super) session_id: &'a str,
    pub(super) root_session_id: &'a str,
    pub(super) source_label: Option<&'a str>,
    pub(super) card_id: &'a str,
    pub(super) prompt: &'a str,
    pub(super) impact_boundary: &'a str,
    pub(super) options: &'a [DisambiguationOption],
    pub(super) allow_multi: bool,
}

fn eq_display_text_ignoring_ascii_case_and_slashes(a: &str, b: &str) -> bool {
    let mut chars_a = a.chars();
    let mut chars_b = b.chars();
    loop {
        match (chars_a.next(), chars_b.next()) {
            (None, None) => return true,
            (Some(ca), Some(cb)) => {
                let na = if ca == '\\' {
                    '/'
                } else {
                    ca.to_ascii_lowercase()
                };
                let nb = if cb == '\\' {
                    '/'
                } else {
                    cb.to_ascii_lowercase()
                };
                if na != nb {
                    return false;
                }
            }
            _ => return false,
        }
    }
}

/// Returns the secondary anchor line only when it adds distinct context beyond
/// `label` (suppressing duplicate path lines like `team_a/report.md` twice).
pub(super) fn disambiguation_option_subtitle<'a>(
    label: &str,
    anchor: &'a str,
) -> Option<&'a str> {
    let trimmed = anchor.trim();
    if trimmed.is_empty()
        || eq_display_text_ignoring_ascii_case_and_slashes(
            trimmed,
            label.trim(),
        )
    {
        None
    } else {
        Some(trimmed)
    }
}

pub(super) fn render_disambiguation_card(
    input: DisambiguationCardInput<'_>,
    props: &PendingCardsSlotProps,
    theme: theme::ResolvedTheme,
    on_action: &PendingCardActionHandler,
) -> AnyElement {
    let card_hash = stable_card_hash(&[input.session_id, input.card_id]);
    let resolving = props.is_session_resolving(input.session_id);
    let card_key = (input.session_id.to_owned(), input.card_id.to_owned());
    let selected_ids: Vec<String> =
        props.selected_options.get(&card_key).map_or_default(|ids| {
            ids.iter()
                .filter(|oid| {
                    input.options.iter().any(|opt| &opt.object_id == *oid)
                })
                .cloned()
                .collect()
        });

    let mut option_list = div().w_full().flex().flex_col().gap(px(6.));
    if input.options.is_empty() {
        option_list = option_list.child(
            div()
                .w_full()
                .px(theme.space(10.))
                .py(theme.space(8.))
                .rounded(theme.radius_control())
                .bg(theme.soft().opacity(0.5))
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(
                    props.i18n.t("card.disambig_empty_hint"),
                )),
        );
    }
    let allow_multi = input.allow_multi;
    for option in input.options {
        let is_selected = selected_ids.contains(&option.object_id);
        let sid = input.session_id.to_owned();
        let root_session_id_opt = input.root_session_id.to_owned();
        let cid = input.card_id.to_owned();
        let oid = option.object_id.clone();
        let opt_hash =
            stable_card_hash(&[input.session_id, input.card_id, &oid]);
        let ext_tag = option.extension.trim().to_ascii_uppercase();
        let label = crate::ports::redact_trace_text(option.label.trim());
        let anchor =
            crate::ports::redact_trace_text(option.anchor_summary.trim());
        let subtitle =
            disambiguation_option_subtitle(&label, &anchor).map(str::to_owned);
        let soft_bg = if is_selected {
            theme.selected_bg()
        } else {
            theme.hover_bg()
        };
        let hover_border = if is_selected {
            theme.selected_ink()
        } else {
            theme.control_border_hover()
        };
        let on_opt_click = Arc::clone(on_action);
        option_list = option_list.child(
            theme::interactive(
                ("disambig-opt", opt_hash),
                SharedString::from(label.clone()),
                &theme,
            )
            .w_full()
            .min_w_0()
            .px(theme.space(12.))
            .py(theme.space(8.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(if is_selected {
                theme.selected_ink()
            } else {
                theme.control_border()
            })
            .bg(if is_selected {
                theme.selected_bg()
            } else {
                theme.canvas()
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(theme.space(8.))
            .when(resolving, |row| row.opacity(0.6))
            .when(!resolving, move |row| {
                row.cursor_pointer().hover(move |style| {
                    style.bg(soft_bg).border_color(hover_border)
                })
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::label(label)),
                    )
                    .when_some(subtitle, |col, sub| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(sub)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(!ext_tag.is_empty(), |row| {
                        row.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(theme.radius_control())
                                .bg(theme.soft())
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .child(crate::selectable::label(ext_tag)),
                        )
                    })
                    .when(is_selected, |row| {
                        row.child(
                            theme::icons::check()
                                .size(px(13.))
                                .text_color(theme.status_active()),
                        )
                    }),
            )
            .on_click(move |_, window, cx| {
                if resolving {
                    return;
                }
                if allow_multi {
                    on_opt_click(
                        PendingCardAction::ToggleDisambigOption {
                            session_id: sid.clone(),
                            card_id: cid.clone(),
                            object_id: oid.clone(),
                        },
                        window,
                        cx,
                    );
                } else {
                    on_opt_click(
                        PendingCardAction::ResolveCard {
                            session_id: sid.clone(),
                            root_session_id: root_session_id_opt.clone(),
                            card_id: cid.clone(),
                            selection: CardSelection::Disambiguate {
                                object_ids: vec![oid.clone()],
                            },
                        },
                        window,
                        cx,
                    );
                }
            }),
        );
    }

    let boundary =
        crate::ports::redact_trace_text(input.impact_boundary.trim());
    let prompt_line = crate::ports::redact_trace_text(input.prompt.trim());

    let card_a11y = if prompt_line.is_empty() {
        None
    } else {
        Some(format!(
            "{} · {}",
            props.i18n.t("card.disambig_title"),
            clamp_chars(&prompt_line, 28)
        ))
    };
    let focused = props.focused_card_id.as_deref() == Some(input.card_id);
    pending_card_shell(
        theme,
        ("pending-disambig-card", card_hash),
        "chat-pending-disambig-card",
        props.i18n.t("card.disambig_title"),
        card_a11y,
        input.source_label.map(str::to_owned),
        focused,
    )
    .when(!boundary.is_empty(), |card| {
        card.child(
            div()
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(boundary)),
        )
    })
    .when(!prompt_line.is_empty(), |card| {
        card.child(
            div()
                .text_size(theme.caption_size())
                .text_color(theme.ink().opacity(0.85))
                .whitespace_normal()
                .child(crate::selectable::label(prompt_line)),
        )
    })
    .child(option_list)
    .when(!input.options.is_empty(), |card| {
        let sid_deny = input.session_id.to_owned();
        let root_deny = input.root_session_id.to_owned();
        let cid_deny = input.card_id.to_owned();
        let on_deny = Arc::clone(on_action);
        card.child(theme::h_divider()).child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_end()
                .gap(theme.space(8.))
                .child(
                    theme::Button::new(
                        ("disambig-deny", card_hash),
                        props.i18n.t("card.tool_deny"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .min_width(px(72.))
                    .disabled(resolving)
                    .on_click(move |_, window, cx| {
                        if resolving {
                            return;
                        }
                        on_deny(
                            PendingCardAction::ResolveCard {
                                session_id: sid_deny.clone(),
                                root_session_id: root_deny.clone(),
                                card_id: cid_deny.clone(),
                                selection: CardSelection::DenyTool {
                                    reason: None,
                                },
                            },
                            window,
                            cx,
                        );
                    }),
                )
                .when(allow_multi, |row| {
                    let sid_confirm = input.session_id.to_owned();
                    let root_confirm = input.root_session_id.to_owned();
                    let cid_confirm = input.card_id.to_owned();
                    let confirm_ids = selected_ids;
                    let on_confirm = Arc::clone(on_action);
                    row.child(
                        theme::Button::new(
                            ("disambig-confirm", card_hash),
                            props.i18n.t("card.disambig_confirm"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .disabled(confirm_ids.is_empty())
                        .loading(resolving)
                        .on_click(
                            move |_, window, cx| {
                                if resolving || confirm_ids.is_empty() {
                                    return;
                                }
                                on_confirm(
                                    PendingCardAction::ResolveCard {
                                        session_id: sid_confirm.clone(),
                                        root_session_id: root_confirm.clone(),
                                        card_id: cid_confirm.clone(),
                                        selection:
                                            CardSelection::Disambiguate {
                                                object_ids: confirm_ids.clone(),
                                            },
                                    },
                                    window,
                                    cx,
                                );
                            },
                        ),
                    )
                }),
        )
    })
    .into_any_element()
}
