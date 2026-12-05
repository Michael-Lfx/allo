//! Grouped library content rendering for list rows and responsive card grids.

use super::super::model::{
    ArtifactAvailability, Category, LibraryItem, LibraryView,
};
use super::super::test_control;
use super::{
    LIST_ROW_HEIGHT, LibraryEvent, LibraryPanel, file_kind_for_library_item,
};
use flowy_ui as theme;
use gpui::{
    Context, IntoElement, ParentElement, SharedString, div, prelude::*, px,
};

/// Two-up at the 960px content cap (`3 * 320 + 2 * 16 > 960`) and one-up on
/// narrow windows. Keep in sync with the library reference notes.
const CARD_MIN_WIDTH: f32 = 320.0;

impl LibraryPanel {
    pub(super) fn content(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let query = self.query_state().read(cx).value().to_string();
        let groups = self.model.groups(&query);
        let mut column = div().w_full().flex().flex_col().gap(px(24.));
        if groups.is_empty() {
            // A first load or a retry shows progress, never a blank column.
            if self.loading {
                return column.child(self.loading_state(cx));
            }
            // A failed first load keeps the retry path inside the content area.
            if self.status.is_some() && self.model.items.is_empty() {
                return column.child(self.load_error_state(cx));
            }
            let is_true_empty = self.model.items.is_empty()
                && query.trim().is_empty()
                && self.model.category == Category::All
                && !self.model.favorites_only;
            // Only the favorites filter is on and nothing else narrows the
            // list: say there are no favorites instead of "no match".
            let no_favorites = !is_true_empty
                && self.model.favorites_only
                && query.trim().is_empty()
                && self.model.category == Category::All;
            let (title_key, body_key) = if is_true_empty {
                ("library.empty.true.title", "library.empty.true.body")
            } else if no_favorites {
                (
                    "library.empty.favorites.title",
                    "library.empty.favorites.body",
                )
            } else {
                ("library.empty.search.title", "library.empty.search.body")
            };
            let mut empty = div()
                .py(px(72.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(14.));
            empty = empty.child(
                theme::EmptyState::new(self.t(title_key), self.t(body_key))
                    .icon(if is_true_empty {
                        theme::icons::folder_open().size(px(28.))
                    } else if no_favorites {
                        theme::icons::star().size(px(28.))
                    } else {
                        theme::icons::search().size(px(28.))
                    })
                    .render(&t),
            );
            if is_true_empty {
                empty = empty.child(test_control(
                    "library-start-conversation",
                    theme::Button::new(
                        "library-start-conversation",
                        self.t("library.start_conversation"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .render(
                        &t,
                        cx.listener(|_, _, _, cx| {
                            cx.emit(LibraryEvent::StartConversationRequested);
                        }),
                    ),
                ));
            } else {
                empty = empty.child(test_control(
                    "library-clear-filters",
                    theme::Button::new(
                        "library-clear-filters",
                        self.t("library.clear_filters"),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .render(
                        &t,
                        cx.listener(|panel, _, window, cx| {
                            panel.query_state().update(cx, |state, cx| {
                                state.set_value("", window, cx);
                            });
                            panel.model.category = Category::All;
                            panel.model.favorites_only = false;
                            cx.emit(LibraryEvent::ClearFiltersRequested);
                            cx.notify();
                        }),
                    ),
                ));
            }
            return column.child(empty);
        }
        for group in groups {
            let body = self.group_body(&group.items, cx);
            column = column.child(if let Some(date) = group.date {
                theme::SectionHeader::new(self.date_label(&date))
                    .meta(format!("({})", group.items.len()))
                    .body(body)
                    .render(&t)
                    .into_any_element()
            } else {
                body.into_any_element()
            });
        }
        column
    }

    fn group_body(
        &self,
        entries: &[LibraryItem],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.model.view == LibraryView::List {
            let t = self.theme(cx);
            let mut rows = div().w_full().flex().flex_col();
            for (index, item) in entries.iter().enumerate() {
                if index > 0 {
                    rows = rows.child(theme::h_divider(&t));
                }
                rows = rows.child(self.row(item, cx));
            }
            rows.into_any_element()
        } else {
            let mut cards = div()
                .w_full()
                .flex()
                .flex_wrap()
                .items_stretch()
                .gap(px(16.));
            for item in entries {
                cards = cards.child(self.card(item, cx));
            }
            cards.into_any_element()
        }
    }

    fn date_label(&self, date: &str) -> String {
        let parts: Vec<&str> = date.split('-').collect();
        if parts.len() != 3 {
            return date.to_string();
        }
        let month = parts[1].trim_start_matches('0');
        let day = parts[2].trim_start_matches('0');
        self.i18n
            .tf("library.date", &[("month", month), ("day", day)])
    }

    /// Format plus size; files under 1 KiB show exact bytes, not `0.0 KiB`.
    fn file_info(&self, format: &str, bytes: u64) -> String {
        if bytes < 1024 {
            self.i18n.tf(
                "library.preview.file_info_bytes",
                &[("format", format), ("size", &bytes.to_string())],
            )
        } else {
            self.i18n.tf(
                "library.preview.file_info",
                &[
                    ("format", format),
                    ("size", &format!("{:.1}", bytes as f64 / 1024.)),
                ],
            )
        }
    }

    pub(super) fn item_description(&self, item: &LibraryItem) -> String {
        let format = if item.extension.is_empty() {
            self.t(item.category.key())
        } else {
            item.extension.trim_start_matches('.').to_uppercase()
        };
        match item.size_bytes {
            Some(bytes) => self.file_info(&format, bytes),
            None => format,
        }
    }

    /// Source title or source status, kept separate from format and size so
    /// a long source name truncates without pushing the size out of view.
    fn item_source_label(&self, item: &LibraryItem) -> Option<String> {
        if item.source_deleted {
            Some(self.t("library.source.deleted"))
        } else if item.source_unavailable {
            Some(self.t("library.source.unavailable"))
        } else if !item.source_title.is_empty() {
            Some(item.source_title.clone())
        } else {
            None
        }
    }

    fn item_status_pills(
        &self,
        item: &LibraryItem,
        t: theme::ResolvedTheme,
    ) -> Vec<gpui::AnyElement> {
        let mut pills = Vec::new();
        match item.availability {
            ArtifactAvailability::Available => {}
            ArtifactAvailability::Missing => {
                pills.push(theme::status_pill(
                    t.status_attention_bg(),
                    t.status_attention(),
                    self.t("library.availability.missing"),
                    None,
                ));
            }
            ArtifactAvailability::Corrupt => {
                pills.push(theme::status_pill(
                    t.danger().opacity(0.14),
                    t.danger(),
                    self.t("library.availability.corrupt"),
                    None,
                ));
            }
        }
        if item.override_used {
            pills.push(theme::status_pill(
                t.status_attention_bg(),
                t.status_attention(),
                self.t("verify.override.badge"),
                None,
            ));
        }
        pills
    }

    fn row(
        &self,
        item: &LibraryItem,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let id = item.id.clone();
        let right_id = item.id.clone();
        let more_id = SharedString::from(format!("library-more-{}", item.id));
        let menu_item = item.id.clone();
        let menu_anchor = more_id.clone();
        let status_pills = self.item_status_pills(item, t);
        let send_btn = (item.availability == ArtifactAvailability::Available)
            .then(|| {
                let send_item = item.id.clone();
                let send_sel = format!("library-send-{}", item.id);
                div()
                    .flex_none()
                    .debug_selector({
                        let sel = send_sel.clone();
                        move || sel
                    })
                    .child(
                        theme::IconButton::new(
                            SharedString::from(send_sel),
                            format!(
                                "{} \u{00b7} {}",
                                item.title,
                                self.t("library.send_to_composer")
                            ),
                            theme::icons::square_pen().size(px(12.)),
                        )
                        .size(theme::ControlSize::Small)
                        .render(
                            &t,
                            cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(LibraryEvent::SendToComposerRequested(
                                    send_item.clone(),
                                ));
                            }),
                        ),
                    )
            });
        let more = theme::IconButton::new(
            more_id.clone(),
            format!("{} \u{00b7} {}", item.title, self.t("library.more")),
            theme::icons::ellipsis().size(px(12.)),
        )
        .size(theme::ControlSize::Small)
        .render(
            &t,
            cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                panel.open_item_menu_anchored(
                    menu_item.clone(),
                    menu_anchor.clone(),
                    cx,
                );
            }),
        );
        theme::interactive(
            SharedString::from(format!("library-row-{}", item.id)),
            item.title.clone(),
            &t,
        )
        .debug_selector({
            let selector = format!("library-row-{}", item.id);
            move || selector
        })
        .w_full()
        .h(px(LIST_ROW_HEIGHT))
        .rounded(t.radius_control())
        .px(px(12.))
        .flex()
        .items_center()
        .gap(px(10.))
        .hover(move |style| style.bg(t.library_selected()).shadow_sm())
        .child(self.file_icon(item, 24., cx))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            theme::Title::new(
                                theme::TitleLevel::Item,
                                item.title.clone(),
                            )
                            .truncate()
                            .render(&t)
                            .flex_1(),
                        )
                        .when(item.favorite, |title| {
                            title.child(
                                theme::icons::star()
                                    .size(px(12.))
                                    .flex_shrink_0()
                                    .text_color(t.status_attention()),
                            )
                        })
                        .children(status_pills)
                        .when(
                            item.pending
                                || self.favorite_pending.contains(&item.id),
                            |title| {
                                title.child(
                                    theme::icons::loader_circle()
                                        .size(px(8.))
                                        .flex_shrink_0()
                                        .text_color(t.library_muted()),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .min_w_0()
                        .child(
                            theme::Text::new(
                                theme::TextRole::Meta,
                                self.item_description(item),
                            )
                            .render(&t)
                            .flex_shrink_0(),
                        )
                        .when_some(
                            self.item_source_label(item),
                            |meta, source| {
                                meta.child(
                                    theme::Text::new(
                                        theme::TextRole::Meta,
                                        source,
                                    )
                                    .truncate()
                                    .render(&t)
                                    .min_w_0(),
                                )
                            },
                        ),
                ),
        )
        .child(
            theme::Text::new(
                theme::TextRole::Meta,
                if item.delivered_time.is_empty() {
                    item.time.clone()
                } else {
                    item.delivered_time.clone()
                },
            )
            .render(&t)
            .flex_shrink_0(),
        )
        .child(div().w(px(1.)).flex_shrink_0())
        .children(send_btn)
        .child(theme::anchor_trigger(
            div()
                .id(format!("{more_id}-anchor"))
                .debug_selector({
                    let selector = format!("library-more-{}", item.id);
                    move || selector
                })
                .child(more),
            more_id,
            &self.ui,
        ))
        .when_some(self.item_focus.get(&item.id), |row, focus| {
            row.track_focus(focus).tab_stop(true)
        })
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |panel, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                panel.open_item_menu_at(right_id.clone(), event.position, cx);
            }),
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            panel.preview_item(&id, window, cx);
        }))
    }

    fn file_icon(
        &self,
        item: &LibraryItem,
        size: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let mark = if let Some(kind) = file_kind_for_library_item(item) {
            kind.icon().size(px(size)).into_any_element()
        } else {
            let color = if item.category == Category::Website {
                t.library_website()
            } else {
                t.library_app()
            };
            let glyph = if item.category == Category::Website {
                theme::icons::globe()
            } else {
                theme::icons::app_window()
            };
            div()
                .size(px(size))
                .bg(color)
                .rounded(t.radius_control())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    glyph.size(px(size * 0.58)).text_color(t.library_on_file()),
                )
                .into_any_element()
        };
        div()
            .w(px(size))
            .h(px(size))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(mark)
    }

    fn card(
        &self,
        item: &LibraryItem,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let id = item.id.clone();
        let right_id = item.id.clone();
        let menu_item = item.id.clone();
        let more_id =
            SharedString::from(format!("library-card-more-{}", item.id));
        let menu_anchor = more_id.clone();
        let status_pills = self.item_status_pills(item, t);
        let card_send_btn =
            (item.availability == ArtifactAvailability::Available).then(|| {
                let send_item = item.id.clone();
                let send_sel = format!("library-card-send-{}", item.id);
                div()
                    .flex_none()
                    .debug_selector({
                        let sel = send_sel.clone();
                        move || sel
                    })
                    .child(
                        theme::IconButton::new(
                            SharedString::from(send_sel),
                            format!(
                                "{} \u{00b7} {}",
                                item.title,
                                self.t("library.send_to_composer")
                            ),
                            theme::icons::square_pen().size(px(12.)),
                        )
                        .size(theme::ControlSize::Small)
                        .render(
                            &t,
                            cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(LibraryEvent::SendToComposerRequested(
                                    send_item.clone(),
                                ));
                            }),
                        ),
                    )
            });
        let more = theme::IconButton::new(
            more_id.clone(),
            format!("{} \u{00b7} {}", item.title, self.t("library.more")),
            theme::icons::ellipsis().size(px(12.)),
        )
        .size(theme::ControlSize::Small)
        .render(
            &t,
            cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                panel.open_item_menu_anchored(
                    menu_item.clone(),
                    menu_anchor.clone(),
                    cx,
                );
            }),
        );
        theme::interactive(
            SharedString::from(format!("library-card-{}", item.id)),
            item.title.clone(),
            &t,
        )
        .debug_selector({
            let selector = format!("library-card-{}", item.id);
            move || selector
        })
        // Fixed width so a card looks the same whether its date group has
        // one item or many; only shrink when the container is narrower.
        .w(px(CARD_MIN_WIDTH))
        .max_w_full()
        .flex_none()
        .min_h(px(176.))
        .rounded(t.radius_card())
        .border_1()
        .border_color(t.hairline())
        .bg(t.card())
        .p(px(16.))
        .flex()
        .flex_col()
        .gap(px(10.))
        .hover(move |style| style.bg(t.library_selected()).shadow_md())
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(self.file_icon(item, 28., cx))
                        .when(item.favorite, |row| {
                            row.child(
                                theme::icons::star()
                                    .size(px(13.))
                                    .flex_shrink_0()
                                    .text_color(t.status_attention()),
                            )
                        })
                        .children(status_pills)
                        .when(self.favorite_pending.contains(&item.id), |row| {
                            row.child(
                                theme::icons::loader_circle()
                                    .size(px(10.))
                                    .flex_shrink_0()
                                    .text_color(t.library_muted()),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .children(card_send_btn)
                        .child(theme::anchor_trigger(
                            div()
                                .id(format!("{more_id}-anchor"))
                                .debug_selector({
                                    let selector =
                                        format!("library-more-{}", item.id);
                                    move || selector
                                })
                                .child(more),
                            more_id,
                            &self.ui,
                        )),
                ),
        )
        .child(
            theme::Title::new(theme::TitleLevel::Card, item.title.clone())
                .id(format!("library-card-title-{}", item.id))
                .truncate()
                .render(&t),
        )
        .child(
            theme::Text::new(
                theme::TextRole::Body,
                self.item_description(item),
            )
            .id(format!("library-card-body-{}", item.id))
            .render(&t)
            .whitespace_normal(),
        )
        .when_some(self.item_source_label(item), |card, source| {
            card.child(
                theme::Text::new(theme::TextRole::Meta, source)
                    .id(format!("library-card-source-{}", item.id))
                    .truncate()
                    .render(&t),
            )
        })
        .child(
            theme::Text::new(
                theme::TextRole::Meta,
                if item.delivered_time.is_empty() {
                    item.time.clone()
                } else {
                    item.delivered_time.clone()
                },
            )
            .id(format!("library-card-time-{}", item.id))
            .render(&t),
        )
        .when_some(self.item_focus.get(&item.id), |card, focus| {
            card.track_focus(focus).tab_stop(true)
        })
        .on_mouse_down(
            gpui::MouseButton::Right,
            cx.listener(move |panel, event: &gpui::MouseDownEvent, _, cx| {
                cx.stop_propagation();
                panel.open_item_menu_at(right_id.clone(), event.position, cx);
            }),
        )
        .on_click(cx.listener(move |panel, _, window, cx| {
            panel.preview_item(&id, window, cx);
        }))
    }
}
