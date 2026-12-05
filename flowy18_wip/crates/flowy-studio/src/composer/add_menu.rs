//! Unified `+` composer popover with a fixed 5-row scrollbar-free Root menu
//! and an in-place `Skills` sub-page (`AddMenuPage::Root | Skills`).

use flowy_agent::{MAX_SKILL_INVOCATIONS, SkillInvocationRef};
use flowy_ui as theme;
use flowy_ui::drawn_icon::{DrawnIcon, DrawnIconController, StrokeGlyph};
use gpui::{
    AnyElement, ClickEvent, Context, ElementId, FontWeight, Hsla, IntoElement,
    Window, div, prelude::*, px,
};

use crate::panel::{AddMenuPage, StudioPanel};

const ADD_MENU_WIDTH_PX: f32 = 256.0;

struct AddMenuRowSpec {
    id: ElementId,
    glyph: StrokeGlyph,
    glyph_color: Hsla,
    title: String,
    subtitle: Option<String>,
    selected: bool,
    trailing: Option<AnyElement>,
}

impl StudioPanel {
    pub(crate) fn composer_add_menu(
        &self,
        max_height_px: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let body = match self.add_menu_page {
            AddMenuPage::Root => {
                self.add_menu_root_page(window, cx).into_any_element()
            }
            AddMenuPage::Skills => self
                .add_menu_skills_page(max_height_px, window, cx)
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
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(6.0);
        let files_row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-local-files".into(),
                glyph: StrokeGlyph::Paperclip,
                glyph_color: self.theme.muted().into(),
                title: self.t("composer.add_local_files"),
                subtitle: None,
                selected: false,
                trailing: None,
            },
            window,
            cx,
            cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.pick_composer_local_files(cx);
            }),
        );
        let mention_row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-mention-context".into(),
                glyph: StrokeGlyph::FileText,
                glyph_color: self.theme.muted().into(),
                title: self.t("composer.add_mention_context"),
                subtitle: None,
                selected: false,
                trailing: Some(self.add_menu_key_hint("@").into_any_element()),
            },
            window,
            cx,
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
                glyph: StrokeGlyph::Sparkles,
                glyph_color: if mounted_count > 0 {
                    self.theme.status_active().into()
                } else {
                    self.theme.muted().into()
                },
                title: self.t("composer.add_skills_entry"),
                subtitle: None,
                selected: false,
                trailing: Some(skills_trailing),
            },
            window,
            cx,
            cx.listener(|panel, _, _, cx| {
                panel.add_menu_page = AddMenuPage::Skills;
                cx.notify();
            }),
        );

        let connectors_row = self.connectors_placeholder_row(window, cx);
        let verify_row = self.semantic_verify_row(window, cx);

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
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(6.0);
        let mounted_ids = self.composer.read(cx).mounted_skill_ids(cx);
        let mounted_count = mounted_ids.len();
        let back_btn = theme::interactive(
            "composer-add-skills-back",
            format!(
                "{} \u{00b7} {}",
                self.t("composer.add_skills_back"),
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
        .child(self.t("composer.add_skills_back"))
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
                        glyph: StrokeGlyph::Sparkles,
                        glyph_color: if selected {
                            self.theme.status_active().into()
                        } else {
                            self.theme.muted().into()
                        },
                        title: skill.title.clone(),
                        subtitle: Some(skill.summary.clone()),
                        selected,
                        trailing: None,
                    },
                    window,
                    cx,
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
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        on_click: T,
    ) -> impl IntoElement + use<T> {
        let subtitle = spec.subtitle.filter(|s| !s.is_empty());
        let has_subtitle = subtitle.is_some();
        let a11y_label = match subtitle.as_deref() {
            Some(sub) => format!("{} \u{00b7} {sub}", spec.title),
            None => spec.title.clone(),
        };
        let policy = self.theme.motion_policy();
        let icon_id: ElementId = (spec.id.clone(), "icon").into();
        let check_id: ElementId = (spec.id.clone(), "check").into();
        let icon_ctrl =
            DrawnIconController::use_for(icon_id.clone(), window, cx);
        let hover_ctrl = icon_ctrl.clone();
        let icon = DrawnIcon::new(icon_id, spec.glyph)
            .size(px(13.))
            .color(spec.glyph_color)
            .policy(policy)
            .controller(icon_ctrl);

        theme::interactive(spec.id, a11y_label, &self.theme)
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft()))
            .on_hover(move |hovered, _, cx| {
                hover_ctrl.set_hovered(*hovered, cx);
            })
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
                    DrawnIcon::new(check_id, StrokeGlyph::Check)
                        .size(px(13.))
                        .color(self.theme.status_active())
                        .policy(policy),
                )
            })
            .on_click(on_click)
    }

    fn connectors_placeholder_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let policy = self.theme.motion_policy();
        let icon_ctrl = DrawnIconController::use_for(
            "composer-add-connectors-icon",
            window,
            cx,
        );
        let hover_ctrl = icon_ctrl.clone();
        div()
            .id("composer-add-connectors-row")
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .on_hover(move |hovered, _, cx| {
                hover_ctrl.set_hovered(*hovered, cx);
            })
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
                        DrawnIcon::new(
                            "composer-add-connectors-icon",
                            StrokeGlyph::Plug,
                        )
                        .size(px(13.))
                        .color(self.theme.muted())
                        .policy(policy)
                        .controller(icon_ctrl),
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

    fn semantic_verify_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let verify_on = self.agent.semantic_verify_enabled();
        let verify_label = self.t("env.toggle_l3_label");
        let verify_state = if verify_on {
            self.t("env.state_on")
        } else {
            self.t("env.state_off")
        };
        let policy = self.theme.motion_policy();
        let icon_ctrl = DrawnIconController::use_for(
            "composer-add-verify-icon",
            window,
            cx,
        );
        let hover_ctrl = icon_ctrl.clone();
        theme::interactive(
            "composer-add-verify-toggle",
            format!("{verify_label} \u{00b7} {verify_state}"),
            &self.theme,
        )
        .w_full()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .on_hover(move |hovered, _, cx| {
            hover_ctrl.set_hovered(*hovered, cx);
        })
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    DrawnIcon::new(
                        "composer-add-verify-icon",
                        StrokeGlyph::ShieldCheck,
                    )
                    .size(px(13.))
                    .color(if verify_on {
                        self.theme.status_verified()
                    } else {
                        self.theme.muted()
                    })
                    .policy(policy)
                    .controller(icon_ctrl),
                )
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(verify_label),
                ),
        )
        .child(
            div()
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
                        DrawnIcon::new(
                            "composer-add-verify-check",
                            StrokeGlyph::Check,
                        )
                        .size(px(10.))
                        .color(self.theme.status_verified())
                        .policy(policy),
                    )
                })
                .child(verify_state),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.toggle_semantic_verify(cx);
        }))
    }
}
