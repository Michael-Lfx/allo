use super::FlowyApp;
use flowy_ui as theme;
use gpui::{
    Context, FontWeight, SharedString, Window, div, prelude::*, px, rgb,
};

const PAGE: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Video,
    App,
    Site,
    Image,
    Slides,
}

impl Kind {
    const fn key(self) -> &'static str {
        match self {
            Self::Video => "gallery.kind_video",
            Self::App => "gallery.kind_app",
            Self::Site => "gallery.kind_site",
            Self::Image => "gallery.kind_image",
            Self::Slides => "gallery.kind_slides",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Filter {
    All,
    Kind(Kind),
}

impl Filter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Kind(Kind::Video),
        Self::Kind(Kind::App),
        Self::Kind(Kind::Site),
        Self::Kind(Kind::Image),
        Self::Kind(Kind::Slides),
    ];

    const fn key(self) -> &'static str {
        match self {
            Self::All => "gallery.all",
            Self::Kind(kind) => kind.key(),
        }
    }

    fn matches(self, kind: Kind) -> bool {
        match self {
            Self::All => true,
            Self::Kind(wanted) => wanted == kind,
        }
    }
}

struct Item {
    id: &'static str,
    key: &'static str,
    body: &'static str,
    kind: Kind,
    tint: u32,
    strip: bool,
}

const GALLERY: &[Item] = &[
    Item {
        id: "documentary",
        key: "gallery.documentary",
        body: "gallery.documentary_body",
        kind: Kind::Video,
        tint: 0x009b_b0b8,
        strip: true,
    },
    Item {
        id: "budget",
        key: "gallery.budget",
        body: "gallery.budget_body",
        kind: Kind::App,
        tint: 0x0024_3044,
        strip: true,
    },
    Item {
        id: "fashion",
        key: "gallery.fashion",
        body: "gallery.fashion_body",
        kind: Kind::Image,
        tint: 0x00d7_b48a,
        strip: true,
    },
    Item {
        id: "cafe",
        key: "gallery.cafe",
        body: "gallery.cafe_body",
        kind: Kind::Image,
        tint: 0x00e6_d2b8,
        strip: true,
    },
    Item {
        id: "pyramid",
        key: "gallery.pyramid",
        body: "gallery.pyramid_body",
        kind: Kind::Video,
        tint: 0x00c4_8a4a,
        strip: true,
    },
    Item {
        id: "anime",
        key: "gallery.anime",
        body: "gallery.anime_body",
        kind: Kind::Video,
        tint: 0x00e7_a15a,
        strip: false,
    },
    Item {
        id: "bedtime",
        key: "gallery.bedtime",
        body: "gallery.bedtime_body",
        kind: Kind::Video,
        tint: 0x00f0_c27a,
        strip: false,
    },
    Item {
        id: "house",
        key: "gallery.house",
        body: "gallery.house_body",
        kind: Kind::Video,
        tint: 0x008e_a8c8,
        strip: false,
    },
    Item {
        id: "bee",
        key: "gallery.bee",
        body: "gallery.bee_body",
        kind: Kind::Video,
        tint: 0x00e0_b000,
        strip: false,
    },
    Item {
        id: "fashion-film",
        key: "gallery.fashion_film",
        body: "gallery.fashion_film_body",
        kind: Kind::Video,
        tint: 0x00a0_4030,
        strip: false,
    },
    Item {
        id: "neon",
        key: "gallery.neon",
        body: "gallery.neon_body",
        kind: Kind::Video,
        tint: 0x0030_20a0,
        strip: false,
    },
    Item {
        id: "esports",
        key: "gallery.esports",
        body: "gallery.esports_body",
        kind: Kind::Video,
        tint: 0x0080_1020,
        strip: false,
    },
    Item {
        id: "motion",
        key: "gallery.motion",
        body: "gallery.motion_body",
        kind: Kind::Video,
        tint: 0x00e0_5010,
        strip: false,
    },
    Item {
        id: "cinema",
        key: "gallery.cinema",
        body: "gallery.cinema_body",
        kind: Kind::Video,
        tint: 0x0020_2840,
        strip: false,
    },
    Item {
        id: "bike",
        key: "gallery.bike",
        body: "gallery.bike_body",
        kind: Kind::Video,
        tint: 0x0060_6870,
        strip: false,
    },
    Item {
        id: "soda",
        key: "gallery.soda",
        body: "gallery.soda_body",
        kind: Kind::Video,
        tint: 0x00b0_d070,
        strip: false,
    },
    Item {
        id: "trip",
        key: "gallery.trip",
        body: "gallery.trip_body",
        kind: Kind::Site,
        tint: 0x0060_90c0,
        strip: false,
    },
    Item {
        id: "slides",
        key: "gallery.slides",
        body: "gallery.slides_body",
        kind: Kind::Slides,
        tint: 0x00c0_8060,
        strip: false,
    },
];

fn strip_items() -> impl Iterator<Item = &'static Item> {
    GALLERY.iter().filter(|item| item.strip)
}

fn strip_slots() -> usize {
    strip_items().count().saturating_add(1)
}

fn page_count() -> usize {
    strip_slots().div_ceil(PAGE)
}

fn item_by_id(id: &str) -> Option<&'static Item> {
    GALLERY.iter().find(|item| item.id == id)
}

fn similar(item: &Item) -> Vec<&'static Item> {
    let mut picked = Vec::new();
    for other in GALLERY {
        if other.id != item.id && other.kind == item.kind {
            picked.push(other);
            if picked.len() == 4 {
                return picked;
            }
        }
    }
    for other in GALLERY {
        if other.id != item.id && !picked.iter().any(|kept| kept.id == other.id)
        {
            picked.push(other);
            if picked.len() == 4 {
                break;
            }
        }
    }
    picked
}

impl FlowyApp {
    pub fn gallery_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let pages = page_count();
        let page = self.gallery.page.min(pages.saturating_sub(1));
        let start = page.saturating_mul(PAGE);
        let mut row = div().flex().gap_4();
        for index in start..start.saturating_add(PAGE).min(strip_slots()) {
            row = if index + 1 == strip_slots() {
                row.child(self.see_all_card(cx))
            } else {
                let item = strip_items().nth(index).expect("strip slot");
                row.child(self.gallery_card(item, cx))
            };
        }
        div()
            .relative()
            .child(row)
            .when(page > 0, |strip| {
                strip.child(gallery_arrow(self, "gallery-prev", true, cx))
            })
            .when(page + 1 < pages, |strip| {
                strip.child(gallery_arrow(self, "gallery-next", false, cx))
            })
    }
}

fn gallery_arrow(
    app: &FlowyApp,
    id: &'static str,
    previous: bool,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let theme = &app.theme;
    // `IconButton::render` is opaque, so the edge placement lives on this shell.
    let button = theme::IconButton::new(
        id,
        app.t(if previous { "ui.previous" } else { "ui.next" }),
        if previous {
            theme::icons::chevron_left()
        } else {
            theme::icons::chevron_right()
        },
    )
    .size(theme::ControlSize::Small)
    .variant(theme::ControlVariant::Secondary)
    .render(
        theme,
        cx.listener(move |app, _event, _window, cx| {
            cx.stop_propagation();
            if previous {
                app.gallery.page = app.gallery.page.saturating_sub(1);
            } else {
                let last = page_count().saturating_sub(1);
                app.gallery.page = app.gallery.page.saturating_add(1).min(last);
            }
            cx.notify();
        }),
    );
    div()
        .absolute()
        .top(px(58.))
        .when(previous, |shell| shell.left(px(8.)))
        .when(!previous, |shell| shell.right(px(8.)))
        .child(button)
}

impl FlowyApp {
    fn gallery_card(
        &self,
        item: &Item,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = item.id;
        let hover_border = self.theme.control_border_hover();
        let hover_bg = self.theme.soft();
        theme::interactive(item.id, self.t(item.kind.key()), &self.theme)
            .flex_1()
            .min_w_0()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .overflow_hidden()
            .flex()
            .flex_col()
            .cursor_pointer()
            .hover(move |card| card.border_color(hover_border).bg(hover_bg))
            .on_click(cx.listener(move |app, _event, _window, cx| {
                app.open_idea(id, cx);
            }))
            .child(thumb(&self.theme, item.tint, self.t(item.kind.key())))
            .child(
                div()
                    .p(px(12.))
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .whitespace_normal()
                    .child(self.t(item.key)),
            )
    }

    fn see_all_card(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let count = GALLERY.len().to_string();
        let hover_border = self.theme.control_border_hover();
        theme::interactive(
            "gallery-see-all",
            self.t("gallery.see_all"),
            &self.theme,
        )
        .flex_1()
        .min_w_0()
        .rounded(self.theme.radius_card())
        .border_1()
        .border_color(self.theme.hairline())
        .bg(self.theme.soft())
        .overflow_hidden()
        .cursor_pointer()
        .hover(move |card| card.border_color(hover_border))
        .on_click(cx.listener(|app, _event, _window, cx| {
            app.activate_dialog(super::state::ActiveDialog::Ideas, cx);
            app.gallery.idea_filter = Filter::All;
            cx.notify();
        }))
        .child(
            div()
                .h(px(148.))
                .p(px(12.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(grid_mark())
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .child(self.t("gallery.see_all")),
                )
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.muted())
                        .child(self.tf("gallery.count", &[("count", &count)])),
                ),
        )
    }

    pub(super) fn ideas_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let body = div()
            .w_full()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .child(self.idea_filters(cx))
            .child(theme::h_divider(&self.theme))
            .child(self.idea_grid(cx));

        theme::ModalShell::new("ideas-card", self.t("gallery.see_all"))
            .layer_id("ideas-layer")
            .size(theme::ModalSize::Large)
            .debug_selector("ideas-card")
            .height(theme::SPLIT_MODAL_DEFAULT_HEIGHT)
            .title(self.t("gallery.browse"))
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.active_dialog = super::state::ActiveDialog::None;
                    cx.notify();
                }),
            )
            .scrollable(false)
            .body(body)
            .render(&self.theme, &self.ui, cx)
    }

    fn idea_filters(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut row = div().flex().gap_2().flex_wrap();
        for filter in Filter::ALL {
            let selected = self.gallery.idea_filter == filter;
            let id =
                SharedString::from(format!("idea-filter-{}", filter.key()));
            let hover_bg = self.theme.tab_selected_bg();
            let hover_ink = self.theme.ink();
            row = row.child(
                theme::interactive(id, self.t(filter.key()), &self.theme)
                    .px_3()
                    .py_1()
                    .rounded(self.theme.radius_control())
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .cursor_pointer()
                    .bg(if selected {
                        self.theme.tab_selected_bg()
                    } else {
                        self.theme.card()
                    })
                    .text_color(if selected {
                        self.theme.tab_selected()
                    } else {
                        self.theme.tab_idle()
                    })
                    .border_1()
                    .border_color(if selected {
                        self.theme.control_border()
                    } else {
                        self.theme.hairline()
                    })
                    .hover(move |chip| {
                        if selected {
                            chip
                        } else {
                            chip.bg(hover_bg).text_color(hover_ink)
                        }
                    })
                    .child(self.t(filter.key()))
                    .on_click(cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.gallery.idea_filter = filter;
                        cx.notify();
                    })),
            );
        }
        row
    }

    fn idea_grid(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut grid = theme::scroll_area("idea-grid", &self.theme)
            .a11y_label(self.t("a11y.scroll_ideas_gallery"))
            .scrollbar_inset(self.theme.modal_radius())
            .flex_1()
            .min_h_0()
            .viewport_style(|s| {
                s.flex().flex_wrap().gap_3().content_start().pb_2()
            });
        for item in GALLERY {
            if !self.gallery.idea_filter.matches(item.kind) {
                continue;
            }
            grid = grid.child(self.idea_tile(item, cx));
        }
        grid
    }

    fn idea_tile(
        &self,
        item: &Item,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let idea = item.id;
        let id = SharedString::from(format!("idea-{}", item.id));
        let hover_border = self.theme.control_border_hover();
        let hover_bg = self.theme.soft();
        theme::interactive(id, self.t(item.kind.key()), &self.theme)
            .w(px(260.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .overflow_hidden()
            .flex()
            .flex_col()
            .cursor_pointer()
            .hover(move |card| card.border_color(hover_border).bg(hover_bg))
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                app.open_idea(idea, cx);
            }))
            .child(thumb(&self.theme, item.tint, self.t(item.kind.key())))
            .child(
                div()
                    .p(px(12.))
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .whitespace_normal()
                    .child(self.t(item.key)),
            )
    }

    fn open_idea(&mut self, id: &'static str, cx: &mut Context<'_, Self>) {
        self.activate_dialog(super::state::ActiveDialog::Idea(id), cx);
        self.gallery.idea_note = false;
        cx.notify();
    }

    pub(super) fn idea_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let Some(item) = self.active_dialog.idea().and_then(item_by_id) else {
            return div().id("idea-layer-empty").into_any_element();
        };
        let body_key = item.body;
        let kind_badge = div()
            .px_2()
            .py(px(2.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .border_1()
            .border_color(self.theme.hairline())
            .font(theme::ui_font())
            .text_size(self.theme.helper_size())
            .text_color(self.theme.muted())
            .child(self.t(item.kind.key()));

        let body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t(item.body)),
            )
            .child(idea_stage(self, item, cx))
            .when(self.gallery.idea_note && item.kind == Kind::Video, |card| {
                card.child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.muted())
                        .child(self.t("gallery.play_later")),
                )
            })
            .child(theme::h_divider(&self.theme))
            .child(self.similar_row(item, cx));

        theme::ModalShell::new("idea-card", self.t(item.key))
            .layer_id("idea-layer")
            .size(theme::ModalSize::Large)
            .debug_selector("idea-card")
            .title(self.t(item.key))
            .header_actions(kind_badge)
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.active_dialog = super::state::ActiveDialog::None;
                    app.gallery.idea_note = false;
                    cx.notify();
                }),
            )
            .scroll_a11y_label(self.t("a11y.scroll_idea_dialog"))
            .body_max_height(px(560.))
            .body(body)
            .footer_leading(
                theme::Button::new(
                    "idea-detail-all",
                    self.t("gallery.see_all"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .trailing_icon(theme::icons::chevron_right().size(px(14.)))
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.active_dialog = super::state::ActiveDialog::None;
                        app.gallery.idea_note = false;
                        app.activate_dialog(
                            super::state::ActiveDialog::Ideas,
                            cx,
                        );
                        app.gallery.idea_filter = Filter::All;
                        cx.notify();
                    }),
                ),
            )
            .footer(
                theme::Button::new("idea-use", self.t("gallery.use"))
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Medium)
                    .min_width(px(96.))
                    .render(
                        &self.theme,
                        cx.listener(move |app, _event, _window, cx| {
                            cx.stop_propagation();
                            app.active_dialog =
                                super::state::ActiveDialog::None;
                            app.gallery.idea_note = false;
                            app.fill_prompt_key(body_key, cx);
                        }),
                    ),
            )
            .render(&self.theme, &self.ui, cx)
    }

    fn similar_row(
        &self,
        item: &Item,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut row = div().w_full().flex().gap_3();
        let hover_border = self.theme.control_border_hover();
        let hover_bg = self.theme.soft();
        for other in similar(item) {
            let id = other.id;
            let element_id = SharedString::from(format!("similar-{id}"));
            row = row.child(
                theme::interactive(element_id, self.t(other.key), &self.theme)
                    .flex_1()
                    .min_w_0()
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.card())
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .cursor_pointer()
                    .hover(move |card| {
                        card.border_color(hover_border).bg(hover_bg)
                    })
                    .on_click(cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.open_idea(id, cx);
                    }))
                    .child(poster(&self.theme, other.tint, 84.))
                    .child(
                        div()
                            .p(px(10.))
                            .font(theme::ui_font())
                            .text_size(self.theme.helper_size())
                            .line_height(self.theme.helper_size() * 1.45)
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(self.t(other.key)),
                    ),
            );
        }
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.section_title_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.ink())
                    .child(self.t("gallery.similar")),
            )
            .child(row)
    }
}

fn idea_stage(
    app: &FlowyApp,
    item: &Item,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let mut stage = div()
        .relative()
        .h(px(280.))
        .rounded(app.theme.radius_card())
        .border_1()
        .border_color(app.theme.hairline())
        .overflow_hidden()
        .bg(rgb(item.tint));
    if item.kind == Kind::Video {
        stage = stage.child(transport(app, cx));
    }
    stage
}

fn transport(app: &FlowyApp, cx: &Context<'_, FlowyApp>) -> impl IntoElement {
    div()
        .absolute()
        .bottom_0()
        .left_0()
        .right_0()
        .flex()
        .flex_col()
        .child(
            div()
                .h(px(36.))
                .px_3()
                .flex()
                .items_center()
                .gap_3()
                .bg(rgb(0x0000_0000).opacity(0.55))
                .child(transport_hit(
                    app,
                    "idea-play",
                    theme::icons::play(),
                    cx,
                ))
                .child(
                    div()
                        .text_size(app.theme.caption_size())
                        .text_color(rgb(0x00ff_ffff))
                        .child("0:00 / 0:12"),
                )
                .child(div().flex_1())
                .child(transport_hit(app, "idea-volume", volume_mark(), cx))
                .child(transport_hit(
                    app,
                    "idea-more",
                    theme::icons::ellipsis(),
                    cx,
                ))
                .child(transport_hit(app, "idea-full", full_mark(), cx)),
        )
}

fn transport_hit(
    app: &FlowyApp,
    id: &'static str,
    mark: impl IntoElement,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let theme = &app.theme;
    theme::interactive(
        id,
        app.t(match id {
            "idea-volume" => "ui.volume",
            "idea-full" => "ui.fullscreen",
            _ => "ui.play",
        }),
        theme,
    )
    .h(px(24.))
    .px_1()
    .flex()
    .items_center()
    .justify_center()
    .text_color(rgb(0x00ff_ffff))
    .text_size(app.theme.caption_size())
    .cursor_pointer()
    .child(mark)
    .on_click(cx.listener(|app, _event, _window, cx| {
        cx.stop_propagation();
        app.gallery.idea_note = true;
        cx.notify();
    }))
}

fn volume_mark() -> theme::icons::Icon {
    theme::icons::volume_2().text_color(rgb(0x00ff_ffff))
}

fn full_mark() -> theme::icons::Icon {
    theme::icons::maximize().text_color(rgb(0x00ff_ffff))
}

fn poster(
    theme: &flowy_ui::ResolvedTheme,
    tint: u32,
    height: f32,
) -> impl IntoElement {
    div()
        .w_full()
        .h(px(height))
        .rounded_t(theme.radius_card())
        .bg(rgb(tint))
        .border_b_1()
        .border_color(theme.hairline())
}

fn thumb(
    theme: &flowy_ui::ResolvedTheme,
    tint: u32,
    kind: String,
) -> impl IntoElement {
    div()
        .relative()
        .w_full()
        .h(px(148.))
        .rounded_t(theme.radius_card())
        .bg(rgb(tint))
        .border_b_1()
        .border_color(theme.hairline())
        .child(
            div()
                .absolute()
                .top(px(8.))
                .left(px(8.))
                .px_2()
                .py(px(2.))
                .rounded(theme.radius_control())
                .bg(rgb(0x001c_1c1c).opacity(0.72))
                .text_color(rgb(0x00ff_ffff))
                .text_size(theme.caption_size())
                .child(kind),
        )
}

fn grid_mark() -> theme::icons::Icon {
    theme::icons::layout_grid().size(px(24.))
}

#[cfg(test)]
mod tests {
    use super::{GALLERY, page_count, similar, strip_slots};

    #[test]
    fn strip_is_six_slots_on_two_pages() {
        assert_eq!(strip_slots(), 6);
        assert_eq!(page_count(), 2);
    }

    #[test]
    fn similar_ideas_leave_out_the_open_item() {
        let anime = GALLERY.iter().find(|item| item.id == "anime").unwrap();
        let row = similar(anime);
        assert!(row.len() <= 4);
        assert!(row.iter().all(|item| item.id != "anime"));
        assert!(row.iter().all(|item| item.kind == super::Kind::Video));
    }

    #[gpui::test]
    fn gallery_modals_center_with_24px_inset_and_large_width(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::app::{FlowyApp, Screen, state::ActiveDialog};
        use crate::session::SessionStore;
        use gpui::{Window, px};
        use std::sync::atomic::{AtomicU64, Ordering};

        fn settle_frames(cx: &mut gpui::VisualTestContext) {
            for _ in 0..60 {
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(32));
                let callbacks = cx.update(Window::simulate_next_frame);
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                if callbacks == 0 {
                    break;
                }
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }

        fn assert_large_centered(
            vcx: &mut gpui::VisualTestContext,
            selector: &'static str,
        ) {
            let vp = vcx.update(|window, _| window.viewport_size());
            let panel = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} bounds must be painted"));
            let inset = flowy_ui::MODAL_VIEWPORT_INSET;
            assert!(panel.left() >= inset - px(0.5));
            assert!(panel.right() <= vp.width - inset + px(0.5));
            assert!(panel.top() >= inset - px(0.5));
            assert!(panel.bottom() <= vp.height - inset + px(0.5));
            assert!(panel.size.width <= px(960.5));
            assert!((panel.center().x - vp.width / 2.).abs() <= px(1.));
            assert!((panel.center().y - vp.height / 2.).abs() <= px(1.));
        }

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "flowy-gallery-modal-test-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");

        let (app, vcx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                app.active_dialog = ActiveDialog::Ideas;
                cx.notify();
            });
        });
        settle_frames(vcx);
        assert_large_centered(vcx, "ideas-card");

        vcx.update(|_window, cx| {
            app.update(cx, |app, cx| {
                app.active_dialog = ActiveDialog::Idea("anime");
                cx.notify();
            });
        });
        settle_frames(vcx);
        assert_large_centered(vcx, "idea-card");

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
