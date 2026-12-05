//! Interactive disambiguation decision card (`PendingCard::Disambiguation`).

use flowy_agent::{CardSelection, DisambiguationOption};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::{clamp_chars, stable_card_hash};
use crate::panel::StudioPanel;

impl StudioPanel {
    #[expect(
        clippy::too_many_arguments,
        reason = "maps 1:1 from PendingCard::Disambiguation fields plus routed owner"
    )]
    pub(super) fn render_disambiguation_card(
        &self,
        session_id: &str,
        root_session_id: &str,
        source_label: Option<&str>,
        card_id: &str,
        prompt: &str,
        impact_boundary: &str,
        options: &[DisambiguationOption],
        allow_multi: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let card_hash = stable_card_hash(&[session_id, card_id]);
        let resolving = self.is_session_resolving(session_id);
        let card_key = (session_id.to_owned(), card_id.to_owned());
        let selected_ids: Vec<String> = self
            .pending_card_selected
            .get(&card_key)
            .map_or_default(|ids| {
                ids.iter()
                    .filter(|oid| {
                        options.iter().any(|opt| &opt.object_id == *oid)
                    })
                    .cloned()
                    .collect()
            });

        let mut option_list = div().w_full().flex().flex_col().gap(px(6.));
        if options.is_empty() {
            option_list = option_list.child(
                div()
                    .w_full()
                    .px(self.theme.space(10.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.5))
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.t("card.disambig_empty_hint"),
                    )),
            );
        }
        for option in options {
            let is_selected = selected_ids.contains(&option.object_id);
            let sid = session_id.to_owned();
            let root_session_id_opt = root_session_id.to_owned();
            let cid = card_id.to_owned();
            let oid = option.object_id.clone();
            let opt_hash = stable_card_hash(&[session_id, card_id, &oid]);
            let ext_tag = option.extension.trim().to_ascii_uppercase();
            let label = crate::ports::redact_trace_text(option.label.trim());
            let anchor =
                crate::ports::redact_trace_text(option.anchor_summary.trim());
            let hover_border = if is_selected {
                self.theme.status_active()
            } else {
                self.theme.control_border_hover()
            };
            option_list = option_list.child(
                theme::interactive(
                    ("disambig-opt", opt_hash),
                    SharedString::from(label.clone()),
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .px(self.theme.space(12.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if is_selected {
                    self.theme.status_active()
                } else {
                    self.theme.control_border()
                })
                .bg(if is_selected {
                    self.theme.status_active_bg()
                } else {
                    self.theme.canvas()
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(self.theme.space(8.))
                .when(resolving, |row| row.opacity(0.6))
                .when(!resolving, move |row| {
                    row.cursor_pointer().hover(move |style| {
                        style.bg(self.theme.soft()).border_color(hover_border)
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
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(label)),
                        )
                        .when(!anchor.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(anchor)),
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
                                    .rounded(self.theme.radius_control())
                                    .bg(self.theme.soft())
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(ext_tag)),
                            )
                        })
                        .when(is_selected, |row| {
                            row.child(
                                theme::icons::check()
                                    .size(px(13.))
                                    .text_color(self.theme.status_active()),
                            )
                        }),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        if panel.is_session_resolving(&sid) {
                            return;
                        }
                        if allow_multi {
                            let entry = panel
                                .pending_card_selected
                                .entry((sid.clone(), cid.clone()))
                                .or_default();
                            if let Some(pos) =
                                entry.iter().position(|x| x == &oid)
                            {
                                entry.remove(pos);
                            } else {
                                entry.push(oid.clone());
                            }
                            cx.notify();
                        } else {
                            let root_opt = root_session_id_opt.clone();
                            panel.resolve_pending_card(
                                sid.clone(),
                                root_opt,
                                cid.clone(),
                                CardSelection::Disambiguate {
                                    object_ids: vec![oid.clone()],
                                },
                                cx,
                            );
                        }
                    },
                )),
            );
        }

        let sid_confirm = session_id.to_owned();
        let root_confirm = root_session_id.to_owned();
        let cid_confirm = card_id.to_owned();
        let sid_deny = session_id.to_owned();
        let root_deny = root_session_id.to_owned();
        let cid_deny = card_id.to_owned();
        let confirm_ids = selected_ids;
        let boundary = crate::ports::redact_trace_text(impact_boundary.trim());
        let prompt_line = crate::ports::redact_trace_text(prompt.trim());

        let card_a11y = if prompt_line.is_empty() {
            None
        } else {
            Some(format!(
                "{} · {}",
                self.t("card.disambig_title"),
                clamp_chars(&prompt_line, 28)
            ))
        };
        let focused = self.pending_card_focus.as_deref() == Some(card_id);
        self.pending_card_shell(
            ("pending-disambig-card", card_hash),
            "chat-pending-disambig-card",
            self.t("card.disambig_title"),
            card_a11y,
            source_label.map(str::to_owned),
            focused,
        )
        .when(!boundary.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(boundary)),
            )
        })
        .when(!prompt_line.is_empty(), |card| {
            card.child(
                div()
                    .text_xs()
                    .text_color(self.theme.ink().opacity(0.85))
                    .whitespace_normal()
                    .child(crate::selectable::label(prompt_line)),
            )
        })
        .child(option_list)
        .when(!options.is_empty(), |card| {
            card.child(theme::h_divider(&self.theme)).child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(self.theme.space(8.))
                    .child(
                        theme::Button::new(
                            ("disambig-deny", card_hash),
                            self.t("card.tool_deny"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .min_width(px(72.))
                        .disabled(resolving)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                if panel.is_session_resolving(&sid_deny) {
                                    return;
                                }
                                panel.resolve_pending_card(
                                    sid_deny.clone(),
                                    root_deny.clone(),
                                    cid_deny.clone(),
                                    CardSelection::DenyTool { reason: None },
                                    cx,
                                );
                            }),
                        ),
                    )
                    .when(allow_multi, |row| {
                        row.child(
                            theme::Button::new(
                                ("disambig-confirm", card_hash),
                                self.t("card.disambig_confirm"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .min_width(px(72.))
                            .disabled(confirm_ids.is_empty())
                            .loading(resolving)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    if panel.is_session_resolving(&sid_confirm)
                                        || confirm_ids.is_empty()
                                    {
                                        return;
                                    }
                                    panel.resolve_pending_card(
                                        sid_confirm.clone(),
                                        root_confirm.clone(),
                                        cid_confirm.clone(),
                                        CardSelection::Disambiguate {
                                            object_ids: confirm_ids.clone(),
                                        },
                                        cx,
                                    );
                                }),
                            ),
                        )
                    }),
            )
        })
        .into_any_element()
    }
}
