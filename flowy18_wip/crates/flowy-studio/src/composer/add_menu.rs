//! Unified `+` composer popover with a fixed 5-row scrollbar-free Root menu
//! and an in-place `Skills` sub-page (`AddMenuPage::Root | Skills`).

use flowy_agent::{MAX_SKILL_INVOCATIONS, SkillInvocationRef};
use flowy_ui as theme;
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, IntoElement, Rgba,
    Window, div, prelude::*, px,
};

use crate::panel::{AddMenuPage, StudioPanel};

const ADD_MENU_WIDTH_PX: f32 = 256.0;

struct AddMenuRowSpec {
    id: ElementId,
    icon: theme::icons::Icon,
    icon_color: Rgba,
    title: String,
    subtitle: Option<String>,
    a11y_label: Option<String>,
    selected: bool,
    trailing: Option<AnyElement>,
}

impl StudioPanel {
    pub(crate) fn composer_add_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let body = match self.add_menu_page {
            AddMenuPage::Root => self.add_menu_root_page(cx).into_any_element(),
            AddMenuPage::Skills => self
                .add_menu_skills_page(max_height_px, cx)
                .into_any_element(),
        };
        self.popover_card(
            "composer-add-menu-panel",
            ADD_MENU_WIDTH_PX,
            8.0,
            4.0,
        )
        .p_0()
        .overflow_hidden()
        .child(body)
    }

    fn add_menu_root_page(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(6.0);
        let files_row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-local-files".into(),
                icon: theme::icons::paperclip(),
                icon_color: self.theme.muted(),
                title: self.t("composer.add_local_files"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: None,
            },
            cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.pick_composer_local_files(cx);
            }),
        );
        let mention_row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-mention-context".into(),
                icon: theme::icons::file_text(),
                icon_color: self.theme.muted(),
                title: self.t("composer.add_mention_context"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: Some(self.add_menu_key_hint("@").into_any_element()),
            },
            cx.listener(|panel, _, window, cx| {
                panel.open_composer_mention_trigger(window, cx);
            }),
        );

        let mounted_count = self.composer.read(cx).mounted_skill_ids(cx).len();
        let skills_trailing = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(self.add_menu_key_hint("/"))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .text_color(if mounted_count > 0 {
                        self.theme.status_active()
                    } else {
                        self.theme.muted()
                    })
                    .child(format!("{mounted_count}/{MAX_SKILL_INVOCATIONS}")),
            )
            .child(
                theme::icons::chevron_right()
                    .size(px(12.))
                    .text_color(self.theme.muted()),
            )
            .into_any_element();
        let skills_row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-skills-entry".into(),
                icon: theme::icons::sparkles(),
                icon_color: if mounted_count > 0 {
                    self.theme.status_active()
                } else {
                    self.theme.muted()
                },
                title: self.t("composer.add_skills_entry"),
                subtitle: None,
                a11y_label: None,
                selected: false,
                trailing: Some(skills_trailing),
            },
            cx.listener(|panel, _, _, cx| {
                panel.add_menu_page = AddMenuPage::Skills;
                cx.notify();
            }),
        );

        let connectors_row = self.connectors_placeholder_row();
        let verify_row = self.semantic_verify_row(cx);

        div()
            .id("composer-add-menu-root")
            .debug_selector(|| "composer-add-menu-root".to_owned())
            .w_full()
            .p(pad)
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(files_row)
            .child(mention_row)
            .child(skills_row)
            .child(connectors_row)
            .child(div().my(px(2.)).child(theme::h_divider(&self.theme)))
            .child(verify_row)
    }

    fn add_menu_skills_page(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(6.0);
        let mounted_ids = self.composer.read(cx).mounted_skill_ids(cx);
        let mounted_count = mounted_ids.len();
        let back_btn = theme::interactive(
            "composer-add-skills-back",
            format!(
                "{} \u{00b7} {}",
                self.t("chat.back"),
                self.t("composer.add_skills_entry")
            ),
            &self.theme,
        )
        .debug_selector(|| "composer-add-skills-back".to_owned())
        .px(px(6.))
        .py(px(4.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(px(4.))
        .font(theme::ui_font())
        .text_size(self.theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .text_color(self.theme.ink())
        .child(
            theme::icons::chevron_left()
                .size(px(13.))
                .text_color(self.theme.muted()),
        )
        .child(self.t("chat.back"))
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.add_menu_page = AddMenuPage::Root;
            cx.notify();
        }));

        let header = div()
            .w_full()
            .px(pad)
            .py(px(6.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(back_btn)
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.soft())
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if mounted_count > 0 {
                        self.theme.status_active()
                    } else {
                        self.theme.muted()
                    })
                    .child(format!("{mounted_count}/{MAX_SKILL_INVOCATIONS}")),
            );

        let mut list = div().w_full().flex().flex_col().gap(px(2.));
        if self.installed_skills.is_empty() {
            list = list.child(
                div()
                    .px(self.theme.space(8.))
                    .py(px(8.))
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("composer.skill_empty"),
                    )),
            );
        } else {
            for (idx, skill) in self.installed_skills.iter().enumerate() {
                let skill_ref = SkillInvocationRef {
                    skill_id: skill.id.clone(),
                    display_label: skill.title.clone(),
                };
                let selected = mounted_ids.iter().any(|id| id == &skill.id);
                let row = self.add_menu_choice_row(
                    AddMenuRowSpec {
                        id: ("skill-opt-item", idx as u64).into(),
                        icon: theme::icons::sparkles(),
                        icon_color: if selected {
                            self.theme.status_active()
                        } else {
                            self.theme.muted()
                        },
                        title: skill.title.clone(),
                        subtitle: Some(skill.summary.clone()),
                        a11y_label: None,
                        selected,
                        trailing: None,
                    },
                    cx.listener(move |panel, _, window, cx| {
                        panel.mount_composer_skill(
                            skill_ref.clone(),
                            window,
                            cx,
                        );
                        cx.notify();
                    }),
                );
                list = list.child(row);
            }
        }

        let scroll_cap = (max_height_px - 44.0).max(96.0);
        div()
            .id("composer-add-menu-skills")
            .debug_selector(|| "composer-add-menu-skills".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .child(header)
            .child(theme::h_divider(&self.theme))
            .child(
                theme::scroll_area("composer-add-menu-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_composer_add_menu"))
                    .debug_selector(|| "composer-add-menu-scroll".to_owned())
                    .w_full()
                    .max_h_viewport(px(scroll_cap))
                    .scrollbar_inset(px(6.))
                    .viewport_style(move |s| s.p(pad))
                    .child(list),
            )
    }

    fn add_menu_key_hint(
        &self,
        symbol: &'static str,
    ) -> impl IntoElement + use<> {
        div()
            .flex_none()
            .px(px(5.))
            .py(px(1.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .font(theme::mono_font())
            .text_size(self.theme.caption_size())
            .text_color(self.theme.muted())
            .child(symbol)
    }

    fn add_menu_choice_row<
        T: Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    >(
        &self,
        spec: AddMenuRowSpec,
        on_click: T,
    ) -> impl IntoElement + use<T> {
        let subtitle = spec.subtitle.filter(|s| !s.is_empty());
        let has_subtitle = subtitle.is_some();
        let a11y_label =
            spec.a11y_label
                .unwrap_or_else(|| match subtitle.as_deref() {
                    Some(sub) => format!("{} \u{00b7} {sub}", spec.title),
                    None => spec.title.clone(),
                });
        let icon = spec
            .icon
            .size(px(13.))
            .flex_none()
            .text_color(spec.icon_color);

        theme::interactive(spec.id, a11y_label, &self.theme)
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .font(theme::ui_font())
                                    .text_size(self.theme.helper_size())
                                    .when(has_subtitle, |el| {
                                        el.font_weight(FontWeight::MEDIUM)
                                    })
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(spec.title),
                            )
                            .when_some(subtitle, |col, sub| {
                                col.child(
                                    div()
                                        .font(theme::ui_font())
                                        .text_size(self.theme.caption_size())
                                        .text_color(self.theme.muted())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(sub),
                                )
                            }),
                    ),
            )
            .when_some(spec.trailing, gpui::ParentElement::child)
            .when(spec.selected, |row| {
                row.child(
                    theme::icons::check()
                        .size(px(13.))
                        .flex_none()
                        .text_color(self.theme.status_active()),
                )
            })
            .on_click(on_click)
    }

    fn connectors_placeholder_row(&self) -> impl IntoElement + use<> {
        div()
            .id("composer-add-connectors-row")
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .font(theme::ui_font())
            .text_size(self.theme.helper_size())
            .text_color(self.theme.muted())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        theme::icons::plug()
                            .size(px(13.))
                            .flex_none()
                            .text_color(self.theme.muted()),
                    )
                    .child(crate::selectable::label(
                        self.t("composer.add_connectors_heading"),
                    )),
            )
            .child(
                div()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(self.theme.radius_pill())
                    .bg(self.theme.soft())
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("composer.add_connectors_soon"),
                    )),
            )
    }

    fn semantic_verify_row(&self, cx: &Context<'_, Self>) -> AnyElement {
        let verify_on = self.agent.semantic_verify_enabled();
        let verify_label = self.t("env.toggle_l3_label");
        let verify_state = if verify_on {
            self.t("env.state_on")
        } else {
            self.t("env.state_off")
        };
        let a11y_label = format!("{verify_label} \u{00b7} {verify_state}");
        let status_pill = div()
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(if verify_on {
                self.theme.status_verified().opacity(0.45)
            } else {
                self.theme.control_border()
            })
            .bg(if verify_on {
                self.theme.status_verified_bg()
            } else {
                self.theme.soft()
            })
            .flex()
            .items_center()
            .gap(px(3.))
            .font(theme::ui_font())
            .text_size(self.theme.caption_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(if verify_on {
                self.theme.status_verified()
            } else {
                self.theme.muted()
            })
            .when(verify_on, |pill| {
                pill.child(
                    theme::icons::check()
                        .size(px(10.))
                        .flex_none()
                        .text_color(self.theme.status_verified()),
                )
            })
            .child(verify_state)
            .into_any_element();

        self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-verify-toggle".into(),
                icon: theme::icons::shield_check(),
                icon_color: if verify_on {
                    self.theme.status_verified()
                } else {
                    self.theme.muted()
                },
                a11y_label: Some(a11y_label),
                title: verify_label,
                subtitle: None,
                selected: false,
                trailing: Some(status_pill),
            },
            cx.listener(|panel, _, _, cx| {
                panel.toggle_semantic_verify(cx);
            }),
        )
        .into_any_element()
    }
}
