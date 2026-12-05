use super::{FlowyApp, InstallPhase};
use crate::app::{
    Section,
    state::{ActiveDialog, MySkillsTab},
};
use flowy_agent::InstalledSkill;
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, Div, FontWeight, Hsla, SharedString, Window, div,
    prelude::*, px,
};

use gpui_kit::base::input::{InputAccessibility, InputEditorStyle};

/// Cards per row. Matches the market shelf (`skills_grid`).
const CARDS_PER_ROW: usize = 3;

impl FlowyApp {
    pub(super) fn open_my_skills(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let label = SharedString::from(self.t("skills.library_search"));
        let ink = Hsla::from(self.theme.ink());
        let muted = Hsla::from(self.theme.muted());
        self.skills.mine_query.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.set_editor_style(InputEditorStyle {
                foreground: ink,
                muted_foreground: muted,
                caret: ink,
                ..Default::default()
            });
            input.set_accessibility(
                InputAccessibility::new(Some(gpui::Role::TextInput))
                    .with_label(Some(label.clone()))
                    .with_placeholder(Some(label)),
            );
        });
        self.skills.mine_tab = MySkillsTab::Installed;
        self.skills.mine_selected = None;
        self.push_section(Section::MySkills, cx);
    }

    pub(in crate::app) fn my_skills_canvas(
        &self,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let selected = self
            .skills
            .mine_selected
            .as_ref()
            .and_then(|(owner, slug)| self.installed_skill_for(owner, slug));
        let browsing = selected.is_none();
        let body = if let Some(skill) = selected {
            div()
                .w_full()
                .max_w(px(theme::PAGE_MAX_WIDTH))
                .mx_auto()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .px(theme::PAGE_INSET)
                .pt_4()
                .child(self.my_skill_details(skill, cx))
                .into_any_element()
        } else {
            self.my_skills_collection(window, cx).into_any_element()
        };
        div()
            .id("my-skills-page")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.my_skills_header(browsing, cx))
            .child(body)
    }

    fn my_skills_header(
        &self,
        browsing: bool,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let actions =
            browsing.then(|| self.my_skills_explore(cx).into_any_element());
        self.section_top_bar(
            "my-skills-top-bar",
            self.t("skills.mine"),
            actions,
            cx,
        )
    }

    fn my_skills_explore(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new(
            "my-skills-explore",
            self.t("skills.library_explore"),
        )
        .framed()
        .size(theme::ControlSize::Small)
        .height(theme::top_bar_control_height(&self.theme))
        .trailing_icon(theme::icons::arrow_right().size(px(14.)))
        .render(
            &self.theme,
            cx.listener(|app, _event, _window, cx| {
                app.select_navigation("skills", Section::Skills, cx);
            }),
        )
    }

    fn my_skills_filter_strip(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let search = div().flex_1().min_w_0().max_w(px(440.)).flex().child(
            theme::SearchField::new(
                "my-skills-search",
                self.t("skills.library_search"),
                self.skills.mine_query.clone(),
            )
            .placeholder(self.t("skills.library_search"))
            .clear_button(
                self.t("library.clear_search"),
                cx.listener(|app, _event, window, cx| {
                    app.skills.mine_query.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                    cx.notify();
                }),
            )
            .render(&self.theme, cx)
            .debug_selector(|| "my-skills-search".to_owned()),
        );
        let check_updates = (self.skills.mine_tab == MySkillsTab::Installed
            && !self.skills.installed.is_empty())
        .then(|| {
            theme::Button::new(
                "my-skills-updates",
                self.t("skills.check_updates"),
            )
            .variant(theme::ControlVariant::Ghost)
            .icon(theme::icons::refresh_cw().size(px(14.)))
            .size(theme::ControlSize::Medium)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.check_skill_updates(cx);
                }),
            )
        });
        div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(self.theme.space(8.))
            .child(search)
            .children(check_updates)
    }

    fn my_skills_collection(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let query = self
            .skills
            .mine_query
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let tab = self.skills.mine_tab;
        let mut cards: Vec<AnyElement> = Vec::new();
        match tab {
            MySkillsTab::Installed => {
                for skill in &self.skills.installed {
                    if matches_query(
                        &query,
                        &[
                            &skill.name,
                            &skill.description,
                            &skill.id.slug,
                            &skill.id.owner_handle,
                        ],
                    ) {
                        cards.push(
                            self.my_installed_card(skill, cx)
                                .into_any_element(),
                        );
                    }
                }
            }
            MySkillsTab::Saved => {
                for key in &self.prefs.skills {
                    if matches_query(&query, &[key]) {
                        cards.push(
                            self.my_saved_card(key, cx).into_any_element(),
                        );
                    }
                }
            }
        }
        let tabs =
            theme::FilterTabs::new("my-skills-tabs", self.t("skills.mine"));
        let tabs = [
            (
                MySkillsTab::Installed,
                "my-skills-installed",
                "skills.library_installed",
            ),
            (MySkillsTab::Saved, "my-skills-saved", "skills.saved"),
        ]
        .into_iter()
        .fold(tabs, |tabs, (value, id, key)| {
            tabs.child(
                theme::filter_chip(id, self.t(key), tab == value, &self.theme)
                    .on_click(cx.listener(move |app, _event, _window, cx| {
                        app.skills.mine_tab = value;
                        app.skills.mine_selected = None;
                        cx.notify();
                    })),
            )
        });
        let body = if cards.is_empty() {
            self.my_skills_empty(tab, !query.is_empty())
                .into_any_element()
        } else {
            Self::my_skills_grid(cards).into_any_element()
        };
        let filter_strip = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(self.my_skills_filter_strip(cx))
            .child(tabs.render());
        let page = theme::PageColumn::new().child(filter_strip).child(body);
        theme::scroll_area(
            if tab == MySkillsTab::Saved {
                "my-skills-saved-scroll"
            } else {
                "my-skills-installed-scroll"
            },
            &self.theme,
        )
        .a11y_label(self.t("a11y.scroll_my_skills_list"))
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(
            div()
                .w_full()
                .min_h_full()
                .min_w_0()
                .child(page.render(window)),
        )
    }

    /// Three equal columns per row, like the market shelf. A short last row is
    /// padded with empty flex cells so its cards keep the same width.
    fn my_skills_grid(cards: Vec<AnyElement>) -> Div {
        let new_row = || div().flex().gap_4().items_stretch();
        let mut column = div().flex().flex_col().gap_4();
        let mut row = new_row();
        let mut filled = 0;
        for card in cards {
            row = row.child(card);
            filled += 1;
            if filled == CARDS_PER_ROW {
                column = column.child(row);
                row = new_row();
                filled = 0;
            }
        }
        if filled > 0 {
            for _ in filled..CARDS_PER_ROW {
                row = row.child(div().flex_1().min_w_0());
            }
            column = column.child(row);
        }
        column
    }

    fn my_skills_empty(&self, tab: MySkillsTab, searching: bool) -> Div {
        let (key, icon) = if searching {
            ("skills.empty", theme::icons::search())
        } else if tab == MySkillsTab::Saved {
            ("skills.library_no_saved", theme::icons::star())
        } else {
            ("skills.no_installed", theme::icons::puzzle())
        };
        div()
            .w_full()
            .min_h(px(240.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_3()
            .text_center()
            .child(self.my_skill_mark(icon))
            .child(
                div()
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .child(self.t(key)),
            )
    }

    fn my_skill_mark(&self, icon: theme::icons::Icon) -> Div {
        div()
            .size(px(42.))
            .rounded(self.theme.radius_tile())
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(self.theme.tab_selected_bg())
            .child(icon.size(px(21.)).text_color(self.theme.ink()))
    }

    fn my_skill_name(&self, name: String) -> Div {
        div()
            .min_w_0()
            .truncate()
            .font(theme::ui_font())
            .text_size(self.theme.body_size() + px(4.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(self.theme.ink())
            .child(name)
    }

    fn my_installed_card(
        &self,
        skill: &InstalledSkill,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let owner = &skill.id.owner_handle;
        let slug = &skill.id.slug;
        let identity = (owner.clone(), slug.clone());
        let use_identity = identity.clone();
        let summary = skill.description.replace(['\n', '\r'], " ");
        let origin = self.skill_text_tag(self.t(origin_key(skill)));
        let manage = theme::IconButton::new(
            "my-skill-manage",
            self.t("settings.manage"),
            theme::icons::ellipsis(),
        )
        .size(theme::ControlSize::Small)
        .render(
            &self.theme,
            cx.listener(move |app, _event, _window, cx| {
                app.skills.mine_selected = Some(identity.clone());
                cx.notify();
            }),
        );
        let try_action = skill.user_invocable.then(|| {
            theme::Button::new("my-skill-use", self.t("skills.try_out"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .trailing_icon(theme::icons::arrow_right().size(px(14.)))
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        if let Some(skill) = app
                            .installed_skill_for(
                                &use_identity.0,
                                &use_identity.1,
                            )
                            .cloned()
                        {
                            app.try_installed_skill(&skill, cx);
                        }
                    }),
                )
        });
        theme::ObjectCard::new(skill.name.clone())
            .icon(installed_icon(skill).size(px(18.)))
            .icon_bg(self.theme.tab_selected_bg())
            .description(summary)
            .trailing(manage)
            .footer(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_h(self.shelf_tag_row_height())
                            .overflow_hidden()
                            .child(div().flex().child(origin)),
                    )
                    .children(try_action),
            )
            .render(&self.theme)
            .id(SharedString::from(format!("my-skill-{owner}/{slug}")))
            .flex_1()
            .min_w_0()
            .min_h(self.shelf_card_height() + px(8.))
    }

    fn my_saved_card(
        &self,
        key: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let address = key.split_once('/');
        let name = address.map_or(key, |(_, slug)| slug);
        let remove = key.to_owned();
        let installed = self
            .installed_skill_for(
                address.map_or("flowy", |(owner, _)| owner),
                name,
            )
            .is_some();
        let mut actions = div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .justify_end();
        if let Some((owner, slug)) = address.filter(|_| !installed) {
            actions = actions.child(self.my_skill_install_action(
                key,
                owner,
                slug,
                flowy_skills::UNVERSIONED,
                "skills.install",
                cx,
            ));
        }
        actions = actions.child(
            theme::Button::new(
                SharedString::from(format!("my-skill-remove-{key}")),
                self.t("skills.remove_saved"),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .render(
                &self.theme,
                cx.listener(move |app, _event, _window, cx| {
                    app.toggle_saved_skill(remove.clone(), cx);
                }),
            ),
        );
        let mut tags = div().flex().gap_1().flex_wrap().items_center();
        let has_tags = address.is_some() || installed;
        if let Some((owner, _)) = address {
            tags = tags.child(self.skill_text_tag(owner.to_owned()));
        }
        if installed {
            tags = tags
                .child(self.skill_text_tag(self.t("skills.library_installed")));
        }
        let footer = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_2()
            .when(has_tags, |col| {
                col.child(
                    div()
                        .w_full()
                        .max_h(self.shelf_tag_row_height())
                        .overflow_hidden()
                        .child(tags),
                )
            })
            .child(actions);
        #[cfg(test)]
        let footer = footer.debug_selector({
            let key = key.to_owned();
            move || format!("my-saved-actions-{key}")
        });
        let card = theme::ObjectCard::new(name.to_owned())
            .icon(theme::icons::star().size(px(18.)))
            .icon_bg(self.theme.tab_selected_bg())
            .footer(footer)
            .render(&self.theme)
            .id(SharedString::from(format!("my-saved-skill-{key}")))
            .flex_1()
            .min_w_0()
            .min_h(self.shelf_card_height());
        #[cfg(test)]
        let card = card.debug_selector({
            let key = key.to_owned();
            move || format!("my-saved-card-{key}")
        });
        card
    }

    fn my_skill_install_action(
        &self,
        key: &str,
        owner: &str,
        slug: &str,
        version: &str,
        label: &'static str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let progress = self
            .skills
            .install
            .as_ref()
            .filter(|install| install.key == key)
            .map(|install| &install.phase);
        let busy = self.skills.install.as_ref().is_some_and(|install| {
            !matches!(install.phase, InstallPhase::Failed(_))
        });
        let button_id = SharedString::from(format!("my-skills-install-{key}"));
        let (key, owner, slug, version) = (
            key.to_owned(),
            owner.to_owned(),
            slug.to_owned(),
            version.to_owned(),
        );
        let loading = progress
            .is_some_and(|phase| !matches!(phase, InstallPhase::Failed(_)));
        let label = progress.filter(|_| loading).map_or_else(
            || self.t(label),
            |phase| self.install_phase_label(phase),
        );
        div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .children(
                progress
                    .filter(|phase| matches!(phase, InstallPhase::Failed(_)))
                    .map(|phase| {
                        div()
                            .min_w_0()
                            .font(theme::ui_font())
                            .text_size(self.theme.caption_size())
                            .line_height(self.theme.caption_size() * 1.5)
                            .text_color(self.theme.danger())
                            .whitespace_normal()
                            .child(self.install_phase_label(phase))
                    }),
            )
            .child(
                theme::Button::new(button_id, label)
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .loading(loading)
                    .disabled(busy && !loading)
                    .render(
                        &self.theme,
                        cx.listener(move |app, _event, _window, cx| {
                            app.install_shelf_skill(
                                &owner, &slug, &version, &key, cx,
                            );
                        }),
                    ),
            )
    }

    fn my_skill_details(
        &self,
        skill: &InstalledSkill,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let auto_id = skill.id.clone();
        let scripts_id = skill.id.clone();
        let uninstall_id = skill.id.clone();
        let key = format!("{}/{}", skill.id.owner_handle, skill.id.slug);
        let newer = skill
            .latest_version
            .as_deref()
            .filter(|latest| *latest != skill.id.version);
        let auto_enabled = skill.model_auto_invocable();
        let auto_label = self.t(if auto_enabled {
            "skills.auto_on"
        } else {
            "skills.auto_off"
        });
        let scripts_label = self.t(if skill.scripts_enabled {
            "skills.scripts_on"
        } else {
            "skills.scripts_off"
        });
        let back = theme::Button::new("my-skill-back", self.t("skills.mine"))
            .icon(theme::icons::arrow_left().size(px(14.)))
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.skills.mine_selected = None;
                    cx.notify();
                }),
            );
        let auto = theme::Switch::new(
            "my-skill-auto",
            auto_label.clone(),
            auto_enabled,
        )
        .disabled(skill.disable_model_invocation)
        .render(
            &self.theme,
            cx.listener(move |app, enabled, _window, cx| {
                app.set_auto_invoke(auto_id.clone(), *enabled, cx);
            }),
        );
        let scripts = theme::Switch::new(
            "my-skill-scripts",
            scripts_label.clone(),
            skill.scripts_enabled,
        )
        .render(
            &self.theme,
            cx.listener(move |app, enabled, _window, cx| {
                if *enabled {
                    app.skills.script_confirm = Some(scripts_id.clone());
                    app.activate_dialog(ActiveDialog::SkillScriptConfirm, cx);
                } else {
                    app.set_scripts_enabled(scripts_id.clone(), false, cx);
                }
            }),
        );
        let actions = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(newer.map(|version| {
                self.my_skill_install_action(
                    &key,
                    &skill.id.owner_handle,
                    &skill.id.slug,
                    version,
                    "skills.update",
                    cx,
                )
            }))
            .when(
                skill.origin != flowy_skills::InstallOrigin::Official,
                |actions| {
                    actions.child(
                        theme::Button::new(
                            "my-skill-uninstall",
                            self.t("skills.uninstall"),
                        )
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |app, _event, _window, cx| {
                                app.uninstall_skill(uninstall_id.clone(), cx);
                            }),
                        ),
                    )
                },
            );
        let heading = div()
            .flex()
            .items_center()
            .gap_3()
            .child(self.my_skill_mark(installed_icon(skill)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(self.my_skill_name(skill.name.clone()))
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(format!(
                                "{} · {}",
                                self.t(origin_key(skill)),
                                skill.id.version
                            )),
                    ),
            );
        theme::scroll_area("my-skill-details-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_my_skill_details"))
            .flex_1()
            .min_h_0()
            .child(
                div()
                    .w_full()
                    .max_w(px(540.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .pb_8()
                    .child(div().flex().child(back))
                    .child(heading)
                    .child(
                        div()
                            .text_size(self.theme.body_size())
                            .whitespace_normal()
                            .text_color(self.theme.muted())
                            .child(skill.description.clone()),
                    )
                    .child(self.my_skill_option(auto_label, auto))
                    .child(self.my_skill_option(scripts_label, scripts))
                    .child(actions),
            )
    }

    fn my_skill_option(&self, label: String, control: impl IntoElement) -> Div {
        theme::SettingRow::new(label, control)
            .top_divider()
            .render(&self.theme)
    }
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    query.is_empty()
        || fields
            .iter()
            .any(|field| field.to_lowercase().contains(query))
}

const fn origin_key(skill: &InstalledSkill) -> &'static str {
    match skill.origin {
        flowy_skills::InstallOrigin::Official => "skills.built_in",
        flowy_skills::InstallOrigin::Community => "skills.community",
        flowy_skills::InstallOrigin::Local => "skills.local",
    }
}

fn installed_icon(skill: &InstalledSkill) -> theme::icons::Icon {
    match (skill.id.owner_handle.as_str(), skill.id.slug.as_str()) {
        ("flowy", "excel") => theme::icons::layout_grid(),
        ("flowy", "pdf") => theme::icons::book(),
        ("flowy", "skill-creator") => theme::icons::sparkles(),
        _ => theme::icons::puzzle(),
    }
}
