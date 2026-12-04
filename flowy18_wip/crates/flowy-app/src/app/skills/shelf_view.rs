//! Market shelf canvas, search/category filters, create/import menu, and shelf cards.

use super::catalog::{MARKET_CATEGORIES, ShelfCard};
use crate::app::FlowyApp;
use flowy_ui as theme;
use gpui::{Context, Pixels, SharedString, Window, div, prelude::*, px};

const SHELF_SUMMARY_LINES: usize = 2;

impl FlowyApp {
    pub(in crate::app) fn skills_canvas(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        self.arm_skills_follow(window, cx);
        let filter_strip = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(self.skills_search_field(cx))
            .child(self.skills_filters(cx));
        let page = theme::PageColumn::new().child(filter_strip);
        let initial_loading =
            self.skills.loading && self.skills.cards.is_empty();
        let content = if initial_loading {
            div()
                .w_full()
                .min_h_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(page.render(window).flex_shrink_0())
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(self.skills_loading_status()),
                )
        } else {
            div()
                .w_full()
                .min_h_full()
                .min_w_0()
                .child(page.child(self.skills_grid(cx)).render(window))
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.skills_header(cx))
            .children(self.skills.import_error.map(|key| {
                self.skills_import_error(key, cx).into_any_element()
            }))
            .child(
                theme::scroll_area("skills-scroll", &self.theme)
                    .track_scroll(&self.skills.scroll)
                    .a11y_label(self.t("a11y.scroll_skills_catalog"))
                    .on_scroll(cx.listener(|app, _event, window, cx| {
                        // The built-in scroller updates the offset before this
                        // listener, so the bottom can be checked in this event.
                        if app.skills_follow_ready(cx) {
                            app.continue_skills(cx);
                        } else {
                            app.arm_skills_follow(window, cx);
                        }
                    }))
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(content),
            )
    }

    fn skills_header(&self, cx: &mut Context<'_, Self>) -> impl IntoElement {
        let actions = div()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(self.skills_mine_button(cx))
            .child(self.skills_create_button(cx))
            .into_any_element();
        self.section_top_bar(
            "skills-top-bar",
            self.t("more.skills"),
            Some(actions),
            cx,
        )
    }

    fn skills_search_field(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div().w_full().min_w_0().max_w(px(440.)).flex().child(
            theme::SearchField::new(
                "skills-search",
                self.t("skills.search"),
                self.skills.query.clone(),
            )
            .placeholder(self.t("skills.search"))
            .clear_button(
                self.t("library.clear_search"),
                cx.listener(|app, _event, window, cx| {
                    app.skills.query.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                    app.touch_skills_query(cx);
                }),
            )
            .render(&self.theme, cx)
            .debug_selector(|| "skills-search".to_owned()),
        )
    }

    fn skills_mine_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("skills-mine", self.t("skills.mine"))
            .framed()
            .size(theme::ControlSize::Small)
            .height(theme::top_bar_control_height(&self.theme))
            .render(
                &self.theme,
                cx.listener(|app, _event, window, cx| {
                    cx.stop_propagation();
                    app.open_my_skills(window, cx);
                }),
            )
    }

    fn skills_create_button(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let open = self.skills.create_menu;
        theme::anchor_trigger(
            theme::SelectField::new(
                "skills-create",
                self.t("skills.create"),
                self.t("skills.create"),
            )
            .size(theme::ControlSize::Small)
            .height(theme::top_bar_control_height(&self.theme))
            .expanded(open)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    let next = !app.skills.create_menu;
                    app.close_dock_popovers();
                    app.prepare_dock_popover_toggle(cx);
                    app.skills.create_menu = next;
                    cx.notify();
                }),
            ),
            "skills-create",
            &self.ui,
        )
    }

    fn skills_import_error(
        &self,
        key: &'static str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .id("skills-import-error")
            .mx_4()
            .mb_2()
            .px_3()
            .py_2()
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(self.theme.danger())
            .bg(self.theme.danger_bg())
            .flex()
            .items_center()
            .gap_2()
            .child(
                theme::icons::circle_alert()
                    .size(px(16.))
                    .text_color(self.theme.danger()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.ink())
                    .whitespace_normal()
                    .child(self.t(key)),
            )
            .child(
                theme::IconButton::new(
                    "skills-import-error-close",
                    self.t("ui.close"),
                    theme::icons::x(),
                )
                .size(theme::ControlSize::Small)
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.skills.import_error = None;
                        cx.notify();
                    }),
                ),
            )
    }

    pub(in crate::app) fn skills_create_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let new_skill_label = self.t("skills.new_skill");
        let hover_bg = self.theme.dock_hover();
        let importing = self.skills.importing;
        theme::menu(
            "skills-create-menu-content",
            self.t("skills.create"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(220.))
        .p(px(6.))
        .child(
            theme::menu_item_with_icon(
                "skills-create-new",
                new_skill_label,
                theme::icons::sparkles()
                    .size(px(16.))
                    .text_color(self.theme.ink()),
                false,
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.skills.create_menu = false;
                    app.studio.update(cx, |panel, cx| {
                        panel.new_task_with_installed_skill(
                            "flowy/skill-creator",
                            cx,
                        );
                    });
                    app.push_section(crate::app::Section::Studio, cx);
                }),
            )
            .h(self.theme.control_height(theme::ControlSize::Medium))
            .px(px(10.))
            .border_0()
            .rounded(self.theme.radius_control())
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(10.))
            .font(theme::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.control_line_height())
            .font_weight(gpui::FontWeight::NORMAL)
            .text_color(self.theme.ink())
            .hover(move |row| row.bg(hover_bg)),
        )
        .child(
            div()
                .my(px(4.))
                .mx(px(4.))
                .child(theme::h_divider(&self.theme)),
        )
        .child(
            theme::menu_item_with_icon(
                "skills-import",
                self.t(if importing {
                    "skills.installing"
                } else {
                    "skills.import"
                }),
                theme::icons::download().size(px(16.)).text_color(
                    if importing {
                        self.theme.muted()
                    } else {
                        self.theme.ink()
                    },
                ),
                importing,
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.skills.create_menu = false;
                    app.prompt_import_skill(cx);
                }),
            )
            .h(self.theme.control_height(theme::ControlSize::Medium))
            .px(px(10.))
            .border_0()
            .rounded(self.theme.radius_control())
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(10.))
            .font(theme::ui_font())
            .text_size(self.theme.body_size())
            .line_height(self.theme.control_line_height())
            .font_weight(gpui::FontWeight::NORMAL)
            .when(!importing, |row| row.hover(move |style| style.bg(hover_bg))),
        )
    }

    fn prompt_import_skill(&mut self, cx: &mut Context<'_, Self>) {
        if self.skills.importing {
            return;
        }
        self.skills.importing = true;
        self.skills.import_error = None;
        cx.notify();
        let selected = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some(self.t("skills.import_prompt").into()),
        });
        cx.spawn(async move |weak, cx| {
            let path = match selected.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                Ok(Ok(None)) => None,
                _ => {
                    let _ = weak.update(cx, |app, cx| {
                        app.skills.importing = false;
                        app.skills.import_error = Some("skills.import_failed");
                        cx.notify();
                    });
                    return;
                }
            };
            let Some(path) = path else {
                let _ = weak.update(cx, |app, cx| {
                    app.skills.importing = false;
                    cx.notify();
                });
                return;
            };
            let _ = weak.update(cx, |app, cx| {
                app.import_skill_path(path, cx);
            });
        })
        .detach();
    }

    fn skills_filters(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut row =
            theme::FilterTabs::new("skills-tabs", self.t("library.categories"));
        let all_selected = self.skills.category.is_none();
        row = row.child(
            theme::filter_chip(
                "skill-filter-all",
                self.t("skills.cat_all"),
                all_selected,
                &self.theme,
            )
            .on_click(cx.listener(|app, _event, _window, cx| {
                cx.stop_propagation();
                app.skills.category = None;
                app.refresh_skills(cx);
            })),
        );
        for (slug, key) in MARKET_CATEGORIES {
            let slug = (*slug).to_owned();
            let selected =
                self.skills.category.as_deref() == Some(slug.as_str());
            let id = SharedString::from(format!("skill-filter-{slug}"));
            let label = self.t(key);
            row = row.child(
                theme::filter_chip(id, label, selected, &self.theme).on_click(
                    cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.skills.category = Some(slug.clone());
                        app.refresh_skills(cx);
                    }),
                ),
            );
        }
        row.render()
    }

    fn skills_grid(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut column = div().flex().flex_col().gap_4();
        if self.skills.cards.is_empty() && !self.skills.loading {
            let message = if self.skills.unavailable {
                self.t("skills.unavailable")
            } else {
                self.t("skills.empty")
            };
            column = column.child(
                div()
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(message),
            );
            return column;
        }
        for chunk in self.skills.cards.chunks(3) {
            let mut row = div().flex().gap_4().items_stretch();
            for skill in chunk {
                row = row.child(self.shelf_card(skill, cx));
            }
            for _ in chunk.len()..3 {
                row = row.child(div().flex_1().min_w_0());
            }
            column = column.child(row);
        }
        if self.skills.loading {
            column = column.child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .child(self.skills_loading_status()),
            );
        }
        column
    }

    fn skills_loading_status(&self) -> impl IntoElement {
        theme::loading_status(
            "skills-loading",
            self.t("ui.loading"),
            &self.theme,
        )
    }

    fn shelf_card(
        &self,
        skill: &ShelfCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let card = skill.clone();
        let element_id = SharedString::from(format!(
            "skill-card-{}-{}",
            skill.owner, skill.slug
        ));
        let title = skill.title.clone();
        let summary = skill.summary.replace(['\n', '\r'], " ");
        theme::ObjectCard::new(title.clone())
            .description(summary)
            .footer(
                div()
                    .w_full()
                    .max_h(self.shelf_tag_row_height())
                    .overflow_hidden()
                    .child(self.shelf_tags(skill)),
            )
            .render_interactive(
                element_id,
                title,
                &self.theme,
                cx.listener(move |app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.open_shelf_card(card.clone(), cx);
                }),
            )
            .flex_1()
            .min_w_0()
            .h(self.shelf_card_height())
    }

    /// Title, two clamped summary lines, and one tag row, matching `ObjectCard` padding.
    pub(super) fn shelf_card_height(&self) -> Pixels {
        let title = self.theme.body_size() * 1.5;
        let summary =
            self.theme.helper_size() * 1.5 * (SHELF_SUMMARY_LINES as f32);
        // 12px top/bottom card padding + 2px border + 2px title/summary gap + 8px body/footer gap.
        px(36.) + title + summary + self.shelf_tag_row_height()
    }

    pub(super) fn shelf_tag_row_height(&self) -> Pixels {
        self.theme.caption_size() * 1.5 + px(4.)
    }

    fn shelf_tags(&self, skill: &ShelfCard) -> impl IntoElement {
        let mut row = div().flex().gap_1().flex_wrap().items_center();
        let author = if skill.official {
            self.t("skills.author_official")
        } else {
            skill.owner.clone()
        };
        row = row.child(self.skill_text_tag(author));
        if skill.version != flowy_skills::UNVERSIONED {
            row = row.child(self.skill_text_tag(skill.version.clone()));
        }
        for category in &skill.categories {
            row = row.child(
                self.skill_text_tag(self.market_category_label(category)),
            );
        }
        row
    }

    pub(super) fn market_category_label(&self, slug: &str) -> String {
        MARKET_CATEGORIES
            .iter()
            .find(|(id, _)| *id == slug)
            .map_or_else(|| slug.to_owned(), |(_, key)| self.t(key))
    }

    pub(super) fn skill_text_tag(
        &self,
        label: impl Into<SharedString>,
    ) -> impl IntoElement {
        div()
            .px_2()
            .py(px(2.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .font(theme::ui_font())
            .text_size(self.theme.helper_size())
            .text_color(self.theme.muted())
            .child(label.into())
    }
}
