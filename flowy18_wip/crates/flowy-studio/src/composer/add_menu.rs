//! Unified `+` composer menu converged into 4 compact groups:
//! (1) Local file/image picker, (2) Insert Skill, (3) Connectors placeholder,
//! and (4) Preferences.

use flowy_agent::SkillInvocationRef;
use flowy_ui as theme;
use flowy_ui::drawn_icon::{DrawnIcon, DrawnIconController, StrokeGlyph};
use gpui::{
    ClickEvent, Context, ElementId, FontWeight, Hsla, IntoElement, Window, div,
    prelude::*, px,
};

use crate::panel::StudioPanel;

struct AddMenuRowSpec {
    id: ElementId,
    glyph: StrokeGlyph,
    glyph_color: Hsla,
    title: String,
    subtitle: Option<String>,
    selected: bool,
}

impl StudioPanel {
    pub(crate) fn composer_add_menu(
        &self,
        max_height_px: f32,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let pad = self.theme.space(8.0);
        let files = self.files_section(window, cx);
        let skills = self.skills_section(window, cx);
        let connectors = self.connectors_section(window, cx);
        let prefs = self.preferences_section(window, cx);
        self.popover_card("composer-add-menu-panel", 296.0, 8.0, 4.0)
            .p_0()
            .overflow_hidden()
            .child(
                theme::scroll_area("composer-add-menu-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_composer_add_menu"))
                    .debug_selector(|| "composer-add-menu-scroll".to_owned())
                    .w_full()
                    .max_h_viewport(px(max_height_px))
                    .scrollbar_inset(px(6.))
                    .viewport_style(move |s| {
                        s.p(pad).flex().flex_col().gap(px(4.))
                    })
                    .child(files)
                    .child(skills)
                    .child(connectors)
                    .child(prefs),
            )
    }

    fn add_menu_section(
        &self,
        heading_key: &str,
        top_divider: bool,
    ) -> gpui::Div {
        div()
            .when(top_divider, |el| {
                el.mt(px(4.)).child(theme::h_divider(&self.theme))
            })
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .px(self.theme.space(8.))
                    .pt(px(if top_divider { 8. } else { 4. }))
                    .pb(px(2.))
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.t(heading_key))),
            )
    }

    fn add_menu_choice_row(
        &self,
        spec: AddMenuRowSpec,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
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
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(icon)
                    .child(
                        div()
                            .min_w_0()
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

    fn files_section(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let row = self.add_menu_choice_row(
            AddMenuRowSpec {
                id: "composer-add-local-files".into(),
                glyph: StrokeGlyph::Paperclip,
                glyph_color: self.theme.muted().into(),
                title: self.t("composer.add_local_files"),
                subtitle: None,
                selected: false,
            },
            window,
            cx,
            cx.listener(|panel, _, _, cx| {
                panel.close_all_popovers();
                panel.pick_composer_local_files(cx);
            }),
        );
        self.add_menu_section("composer.add_files_heading", false)
            .child(row)
    }

    fn skills_section(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let mut section =
            self.add_menu_section("composer.add_skills_heading", true);

        if self.installed_skills.is_empty() {
            return section.child(
                div()
                    .px(self.theme.space(8.))
                    .py(px(6.))
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("composer.skill_empty"),
                    )),
            );
        }

        let mounted_ids = self.composer.read(cx).mounted_skill_ids(cx);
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
                },
                window,
                cx,
                cx.listener(move |panel, _, window, cx| {
                    panel.mount_composer_skill(skill_ref.clone(), window, cx);
                    panel.close_all_popovers();
                }),
            );
            section = section.child(row);
        }
        section
    }

    fn connectors_section(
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
        self.add_menu_section("composer.add_connectors_heading", true)
            .child(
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
                    ),
            )
    }

    fn preferences_section(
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
        self.add_menu_section("composer.add_prefs_heading", true)
            .child(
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
                })),
            )
    }
}
