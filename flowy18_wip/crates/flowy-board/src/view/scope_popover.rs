//! Scope-switcher popover listing Global overview and every active session.

use flowy_studio_ports::SessionBoardGroup;
use flowy_ui as theme;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::{BoardEvent, BoardView, full_access_chip};
use crate::state::BoardScope;

/// Builds the accessible button label for a session entry inside the Board
/// scope popover, appending scope metadata so Windows UIA distinguishes it
/// from the left-sidebar task button that carries bare `title`.
#[must_use]
pub fn scope_option_accessible_label(title: &str, meta: &str) -> String {
    format!("{title} \u{00b7} {meta}")
}

impl BoardView {
    /// Dropdown popover listing Global overview + every active session.
    pub(super) fn board_scope_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_global = self.board_state.scope == BoardScope::Global;
        let mut list = div().w_full().flex().flex_col().gap(px(2.));

        let opt_hover_bg = self.theme.hover_bg();
        let opt_hover_bd = self.theme.control_border_hover();
        list = list.child(
            theme::interactive(
                "board-scope-opt-global",
                self.t("board.scope_global"),
                &self.theme,
            )
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(if is_global {
                self.theme.control_border()
            } else {
                self.theme.card().opacity(0.)
            })
            .bg(if is_global {
                self.theme.selected_bg()
            } else {
                self.theme.card().opacity(0.)
            })
            .when(!is_global, |row| {
                row.hover(move |s| {
                    s.bg(opt_hover_bg).border_color(opt_hover_bd)
                })
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(self.theme.caption_size())
                    .font_weight(if is_global {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(self.theme.ink())
                    .child(theme::selectable::label(
                        self.t("board.scope_global"),
                    )),
            )
            .when(is_global, |row| {
                row.child(
                    theme::icons::check()
                        .size(px(13.))
                        .text_color(self.theme.ink()),
                )
            })
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(BoardEvent::EnterGlobal);
            })),
        );

        let sessions: Vec<&SessionBoardGroup> = self
            .data
            .snapshot
            .sessions
            .iter()
            .filter(|g| !g.archived)
            .collect();
        if !sessions.is_empty() {
            list = list.child(div().py(px(3.)).child(theme::h_divider()));
        }

        for (idx, group) in sessions.iter().enumerate() {
            let selected = self.board_state.selected_session_id()
                == Some(group.session_id.as_str());
            let (dot_col, _, _, _) = self.session_state_visual(group);
            let sid = group.session_id.clone();
            let meta = if group.child_workers.is_empty() {
                self.t("board.direct_turn_tag")
            } else {
                self.tf(
                    "board.works_short_n",
                    &[("count", &group.child_workers.len().to_string())],
                )
            };

            let mut accessible_label =
                scope_option_accessible_label(&group.title, &meta);
            if group.full_access {
                accessible_label = format!(
                    "{accessible_label} \u{00b7} {}",
                    self.t("chat.full_access")
                );
            }
            let access_chip = group.full_access.then(|| {
                full_access_chip(
                    ("board-scope-full-access", idx as u64),
                    self.t("chat.full_access"),
                    self.theme,
                )
            });
            list = list.child(
                theme::interactive(
                    ("board-scope-opt", idx as u64),
                    accessible_label,
                    &self.theme,
                )
                .w_full()
                .px(px(10.))
                .py(px(7.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if selected {
                    self.theme.control_border()
                } else {
                    self.theme.card().opacity(0.)
                })
                .bg(if selected {
                    self.theme.selected_bg()
                } else {
                    self.theme.card().opacity(0.)
                })
                .when(!selected, |row| {
                    row.hover(move |s| {
                        s.bg(opt_hover_bg).border_color(opt_hover_bd)
                    })
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(7.))
                        .flex_none()
                        .rounded(self.theme.radius_pill())
                        .bg(dot_col),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(self.theme.caption_size())
                        .font_weight(if selected {
                            FontWeight::MEDIUM
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(self.theme.ink())
                        .child(group.title.clone()),
                )
                .when_some(access_chip, gpui::ParentElement::child)
                .child(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(theme::selectable::label(meta)),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(BoardEvent::EnterSession(sid.clone()));
                })),
            );
        }

        div()
            .w(px(320.))
            .p(px(6.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.modal_border())
            .bg(self.theme.card())
            .child(
                theme::scroll_area("board-scope-menu-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_board_scope_menu"))
                    .max_h_viewport(px(340.))
                    .child(list),
            )
            .into_any_element()
    }
}
