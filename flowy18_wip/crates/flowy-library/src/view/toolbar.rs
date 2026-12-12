//! Top-bar actions, search/filter toolbar, status banners, and empty/loading states.

use super::{LIST_ROW_HEIGHT, LibraryEvent, LibraryPanel, Popup};
use crate::model::{Category, LibraryView};
use crate::test_control;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    Context, IntoElement, ParentElement, SharedString, div, prelude::*, px,
};

impl LibraryPanel {
    /// Compact top-bar controls (`sort` menu trigger and grid/list switch)
    /// hosted inside either the standalone `library-top-bar` or `FlowyApp`'s
    /// shared `section_top_bar`.
    pub fn render_top_bar_actions(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let t = self.theme(cx);
        let sort = theme::IconButton::new(
            "library-sort",
            self.t("library.sort"),
            theme::icons::sort_desc().size(px(14.)),
        )
        .framed()
        .extent(theme::top_bar_control_height(&t))
        .on_click(cx.listener(|panel, _, _, cx| {
            panel
                .ui
                .overlays
                .update(cx, theme::OverlayHost::clear_point_anchors);
            panel.popup = if panel.popup == Some(Popup::Sort) {
                None
            } else {
                Some(Popup::Sort)
            };
            cx.notify();
        }));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(t.space(8.))
            .child(theme::anchor_trigger(
                div()
                    .id("library-sort-anchor")
                    .debug_selector(|| "library-sort".to_owned())
                    .child(sort),
                "library-sort",
                &self.ui,
            ))
            .child(self.view_switch(cx))
            .into_any_element()
    }

    pub(super) fn toolbar(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let favorite = theme::Button::new(
            "library-favorites-only",
            self.t("library.favorite_only"),
        )
        .size(theme::ControlSize::Small)
        .variant(if self.model.favorites_only {
            theme::ControlVariant::Secondary
        } else {
            theme::ControlVariant::Ghost
        })
        .icon(theme::icons::star())
        .toggled(self.model.favorites_only)
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.model.favorites_only = !panel.model.favorites_only;
            cx.notify();
        }));
        let mut col = div().w_full().flex_shrink_0().flex().flex_col();
        if !self.host_top_bar {
            let center = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(t.space(8.))
                .child(theme::top_bar_title(self.t("dock.library"), &t))
                .child(div().flex_1().min_w_0())
                .child(self.render_top_bar_actions(cx));
            col = col.child(
                theme::TopBar::new("library-top-bar")
                    .surface(theme::TopBarSurface::Canvas)
                    .center(center)
                    .debug_selector("library-top-bar"),
            );
        }
        col.child(
            div()
                .w_full()
                .max_w(px(960.))
                .mx_auto()
                .min_w_0()
                .px(px(24.))
                .pt(px(12.))
                .pb(px(12.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child({
                    let search_label = self.t("library.search");
                    // The wrapper owns the toolbar slot so the search field
                    // still grows to `max_w` inside it.
                    div().flex_1().min_w_0().max_w(px(440.)).flex().when_some(
                        self.query_state(),
                        |slot, query_state| {
                            slot.child(
                                theme::SearchField::new(
                                    "library-search",
                                    search_label.clone(),
                                    query_state,
                                )
                                .placeholder(search_label)
                                .clear_button(
                                    self.t("library.clear_search"),
                                    cx.listener(|panel, _, window, cx| {
                                        if let Some(query) = panel.query_state()
                                        {
                                            query.update(cx, |state, cx| {
                                                state.set_value("", window, cx);
                                            });
                                        }
                                        cx.notify();
                                    }),
                                )
                                .debug_selector("library-search"),
                            )
                        },
                    )
                })
                .child(test_control("library-favorites", favorite)),
        )
    }

    fn view_switch(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let t = self.theme(cx);
        theme::icon_segment_group(&t)
            .child(self.view_segment(LibraryView::Grid, cx))
            .child(self.view_segment(LibraryView::List, cx))
    }

    fn view_segment(
        &self,
        view: LibraryView,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let (id, key, icon) = if view == LibraryView::List {
            ("library-list", "library.view.list", theme::icons::list())
        } else {
            (
                "library-grid",
                "library.view.grid",
                theme::icons::layout_grid(),
            )
        };
        let selector = if view == LibraryView::List {
            "library-view-list"
        } else {
            "library-view-grid"
        };
        // Segments size themselves against the group's fixed height, so the
        // test wrapper has to take that height rather than shrink-wrap it.
        div()
            .id(selector)
            .debug_selector(move || selector.to_owned())
            .h_full()
            .child(theme::icon_segment(
                id,
                self.t(key),
                icon.size(px(14.)),
                self.model.view == view,
                &t,
                cx.listener(move |panel, _, _, cx| {
                    panel.model.view = view;
                    panel.popup = None;
                    panel
                        .ui
                        .overlays
                        .update(cx, theme::OverlayHost::clear_point_anchors);
                    cx.notify();
                }),
            ))
    }

    pub(super) fn filters(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let mut filters = theme::FilterTabs::new(
            "library-filters",
            self.t("library.categories"),
        );
        for (index, category) in Category::ALL.into_iter().enumerate() {
            let selected = self.model.category == category;
            filters = filters.child(
                theme::filter_chip(
                    SharedString::from(format!("library-filter-{index}")),
                    self.t(category.key()),
                    selected,
                    &t,
                )
                .debug_selector(move || {
                    format!("library-filter-{}", category.key())
                })
                .track_focus(&self.category_focus[index])
                .tab_stop(selected)
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.model.category = category;
                    panel.popup = None;
                    panel
                        .ui
                        .overlays
                        .update(cx, theme::OverlayHost::clear_point_anchors);
                    cx.notify();
                }))
                .on_key_down(cx.listener(
                    move |panel, event: &gpui::KeyDownEvent, window, cx| {
                        let next = match event.keystroke.key.as_str() {
                            "right" | "down" => {
                                Some((index + 1) % Category::ALL.len())
                            }
                            "left" | "up" => Some(
                                (index + Category::ALL.len() - 1)
                                    % Category::ALL.len(),
                            ),
                            "home" => Some(0),
                            "end" => Some(Category::ALL.len() - 1),
                            _ => None,
                        };
                        if let Some(next) = next {
                            panel.model.category = Category::ALL[next];
                            panel.category_focus[next].focus(window, cx);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    },
                )),
            );
        }
        // One row of chips that scrolls sideways on narrow windows instead of
        // wrapping into several rows and pushing the file list down.
        theme::scroll_area("library-filters-scroll", &t)
            .horizontal()
            .a11y_label(self.t("library.categories"))
            .w_full()
            .viewport_style(|style| style.pb(px(10.)))
            .child(filters.single_row())
    }

    /// Spinner plus placeholder rows so loading and retrying show progress.
    pub(super) fn loading_state(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let t = self.theme(cx);
        let mut rows = div().w_full().flex().flex_col().gap(px(8.));
        for _ in 0..5 {
            rows = rows.child(
                div()
                    .w_full()
                    .h(px(LIST_ROW_HEIGHT - 8.))
                    .rounded(t.radius_card())
                    .bg(t.soft()),
            );
        }
        div()
            .id("library-loading")
            .debug_selector(|| "library-loading".to_owned())
            .role(gpui::Role::Status)
            .w_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .py(px(24.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(
                        theme::icons::loader_circle()
                            .spinning(t.motion_policy()),
                    )
                    .child(theme::Text::new(
                        theme::TextRole::Body,
                        self.t("library.loading"),
                    )),
            )
            .child(rows)
            .into_any_element()
    }

    /// Full-content error with an explicit recovery action.
    pub(super) fn load_error_state(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let key = self.status.unwrap_or("library.error.catalog");
        div()
            .id("library-load-error")
            .debug_selector(|| "library-load-error".to_owned())
            .role(gpui::Role::Alert)
            .py(px(72.))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(14.))
            .child(
                theme::EmptyState::new(
                    self.t("library.error.load.title"),
                    self.t(key),
                )
                .icon(theme::icons::circle_alert().size(px(28.))),
            )
            .child(test_control(
                "library-retry",
                theme::Button::new("library-retry", self.t("library.retry"))
                    .variant(theme::ControlVariant::Primary)
                    .icon(theme::icons::refresh_cw().size(px(14.)))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(LibraryEvent::RetryLoadRequested);
                    })),
            ))
            .into_any_element()
    }

    /// Non-blocking notice shown above existing content, so a failed refresh
    /// never makes the list look cleared.
    pub(super) fn status_banner(
        &self,
        key: &'static str,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let t = self.theme(cx);
        let retryable =
            matches!(key, "library.error.catalog" | "library.error.source");
        let mut banner = theme::Notice::new("library-status", self.t(key))
            .bordered()
            .debug_selector("library-status")
            .icon(
                theme::icons::circle_alert()
                    .size(px(14.))
                    .text_color(t.status_attention()),
            )
            .w_full()
            .rounded(t.radius_control())
            .text_color(t.ink());
        if retryable {
            banner = banner.trailing(test_control(
                "library-retry",
                theme::Button::new("library-retry", self.t("library.retry"))
                    .size(theme::ControlSize::Small)
                    .variant(theme::ControlVariant::Ghost)
                    .icon(theme::icons::refresh_cw().size(px(12.)))
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(LibraryEvent::RetryLoadRequested);
                    })),
            ));
        }
        div()
            .w_full()
            .max_w(px(960.))
            .mx_auto()
            .px(px(24.))
            .py(px(8.))
            .child(banner)
            .into_any_element()
    }

    /// Result count plus the active filters, with a dedicated clear-search
    /// button, so a narrowed list never looks like a failed load.
    pub(super) fn result_summary(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        // Keep the bar while a background reload runs so the list does not
        // jump up and down on every refresh.
        if self.model.items.is_empty() {
            return None;
        }
        let query = self.query_state().map_or_else(String::new, |state| {
            state.read(cx).value().to_string()
        });
        let query = query.trim().to_owned();
        let count = self.model.filtered(&query).len().to_string();
        let mut filters = vec![self.t(self.model.category.key())];
        if self.model.favorites_only {
            filters.push(self.t("library.favorite_only"));
        }
        if !query.is_empty() {
            filters.push(format!("\u{201c}{query}\u{201d}"));
        }
        let summary = self.i18n.tf(
            "library.result_summary",
            &[("filters", &filters.join(" \u{00b7} ")), ("count", &count)],
        );
        Some(
            div()
                .id("library-result-summary")
                .debug_selector(|| "library-result-summary".to_owned())
                .role(gpui::Role::Status)
                .w_full()
                .min_h(px(28.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    theme::Text::new(theme::TextRole::Meta, summary)
                        .min_w_0()
                        .whitespace_normal(),
                )
                .when(!query.is_empty(), |row| {
                    row.child(test_control(
                        "library-clear-search",
                        theme::Button::new(
                            "library-clear-search",
                            self.t("library.clear_search"),
                        )
                        .size(theme::ControlSize::Small)
                        .variant(theme::ControlVariant::Ghost)
                        .icon(theme::icons::x().size(px(12.)))
                        .on_click(cx.listener(
                            |panel, _, window, cx| {
                                if let Some(query) = panel.query_state() {
                                    query.update(cx, |state, cx| {
                                        state.set_value("", window, cx);
                                    });
                                }
                                cx.notify();
                            },
                        )),
                    ))
                })
                .into_any_element(),
        )
    }
}
