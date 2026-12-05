//! Built-in skill detail, script-enable confirmation, plan unlock, and documentation modals.

use super::catalog::{Skill, skill_by_id};
use crate::app::FlowyApp;
use flowy_ui as theme;
use gpui::{Context, SharedString, Window, div, prelude::*, px, rgb};

impl FlowyApp {
    pub(in crate::app) fn skill_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = self.active_dialog.skill().unwrap_or("");
        if let Some(skill) = skill_by_id(id) {
            self.skill_dialog(skill, cx).into_any_element()
        } else {
            self.skill_stub_dialog(id, cx).into_any_element()
        }
    }

    fn skill_dialog(
        &self,
        skill: &Skill,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let overview = div()
            .w_full()
            .flex()
            .items_start()
            .gap_4()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(self.skill_dialog_cats(skill))
                    .child(self.skill_dialog_meta(skill))
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(self.theme.multiline_line_height())
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(self.t(skill.summary)),
                    ),
            )
            .child(skill_hero(skill, &self.theme));

        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap_4()
            .child(overview)
            .child(theme::h_divider(&self.theme));
        for (index, prompt) in skill.prompts.iter().enumerate() {
            body = body.child(self.skill_prompt_row(index, prompt, cx));
        }

        let (details_btn, primary_btn) = self.skill_dialog_actions(skill, cx);
        theme::ModalShell::new("skill-dialog", self.t(skill.title))
            .layer_id("skill-layer")
            .size(theme::ModalSize::Medium)
            .debug_selector("skill-dialog")
            .title(self.t(skill.title))
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.active_dialog = crate::app::state::ActiveDialog::None;
                    cx.notify();
                }),
            )
            .scroll_a11y_label(self.t("a11y.scroll_skill_dialog"))
            .body_max_height(px(480.))
            .body(body)
            .footer_leading(details_btn)
            .footer(primary_btn)
            .render(&self.theme, &self.ui, cx)
    }

    pub(in crate::app) fn skill_script_confirm_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        if self.active_dialog
            != crate::app::state::ActiveDialog::SkillScriptConfirm
        {
            return div().into_any_element();
        }
        let Some(id) = self.skills.script_confirm.as_ref() else {
            return div().into_any_element();
        };
        let Some(skill) = self
            .skills
            .installed
            .iter()
            .find(|skill| &skill.id == id)
            .cloned()
        else {
            return div().into_any_element();
        };
        let confirm_id = id.clone();
        theme::ModalShell::new(
            "skill-script-confirm",
            self.t("skills.scripts_confirm_title"),
        )
        .layer_id("skill-script-confirm-layer")
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-script-confirm")
        .title(self.t("skills.scripts_confirm_title"))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                app.skills.script_confirm = None;
                app.active_dialog = crate::app::state::ActiveDialog::None;
                cx.notify();
            }),
        )
        .scrollable(false)
        .body(
            div()
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.multiline_line_height())
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(self.tf(
                    "skills.scripts_confirm_body",
                    &[("name", &skill.name)],
                )),
        )
        .footer_leading(
            theme::Button::new("skill-script-cancel", self.t("more.cancel"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .min_width(px(72.))
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.skills.script_confirm = None;
                        app.active_dialog =
                            crate::app::state::ActiveDialog::None;
                        cx.notify();
                    }),
                ),
        )
        .footer(
            theme::Button::new("skill-script-confirm", self.t("skills.enable"))
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Medium)
                .min_width(px(72.))
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        app.set_scripts_enabled(confirm_id.clone(), true, cx);
                        app.skills.script_confirm = None;
                        app.active_dialog =
                            crate::app::state::ActiveDialog::None;
                        cx.notify();
                    }),
                ),
        )
        .render(&self.theme, &self.ui, cx)
    }

    fn skill_stub_dialog(
        &self,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let title = match id {
            "create" => self.t("skills.create"),
            _ => self.t("more.skills"),
        };
        theme::ModalShell::new("skill-stub-dialog", title.clone())
            .layer_id("skill-layer")
            .size(theme::ModalSize::Compact)
            .debug_selector("skill-stub-dialog")
            .title(title)
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    cx.stop_propagation();
                    app.active_dialog = crate::app::state::ActiveDialog::None;
                    cx.notify();
                }),
            )
            .scrollable(false)
            .body(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("skills.placeholder_body")),
            )
            .render(&self.theme, &self.ui, cx)
    }

    fn skill_dialog_cats(&self, skill: &Skill) -> impl IntoElement {
        let mut row = div().flex().gap_1().flex_wrap();
        for category in skill.categories {
            row = row.child(self.skill_text_tag(self.t(category.key())));
        }
        row
    }

    fn skill_dialog_meta(&self, skill: &Skill) -> impl IntoElement {
        let date = self.t(skill.date);
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .text_size(self.theme.caption_size())
            .text_color(self.theme.muted())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        theme::icons::sparkles()
                            .size(px(12.))
                            .text_color(self.theme.muted()),
                    )
                    .child(self.t(skill.author.key())),
            )
            .child(self.tf("skills.updated", &[("date", &date)]))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        theme::icons::user()
                            .size(px(12.))
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        self.tf("skills.used_short", &[("count", skill.uses)]),
                    ),
            )
    }

    fn skill_dialog_actions(
        &self,
        skill: &Skill,
        cx: &Context<'_, Self>,
    ) -> (impl IntoElement, impl IntoElement) {
        let id = skill.id;
        let added = self.skill_is_added(id);
        let can_try = self.skills.installed.iter().any(|item| {
            item.id.owner_handle == "flowy"
                && item.id.slug == id
                && item.user_invocable
        });
        let primary_label = if can_try {
            self.t("skills.try_out")
        } else if added {
            self.t("skills.library_installed")
        } else {
            self.t("skills.add")
        };
        let mut primary = theme::Button::new("skill-add", primary_label)
            .variant(theme::ControlVariant::Primary)
            .size(theme::ControlSize::Medium)
            .disabled(added && !can_try);
        if !added {
            primary = primary.icon(theme::icons::plus().size(px(14.)));
        }
        let primary_el = primary.render(
            &self.theme,
            cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                if app.skill_is_added(id) {
                    app.try_skill(id, cx);
                } else {
                    app.add_skill(id, cx);
                }
            }),
        );
        let details_el =
            theme::Button::new("skill-details", self.t("skills.details"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .icon(theme::icons::book().size(px(14.)))
                .render(
                    &self.theme,
                    cx.listener(move |app, _event, _window, cx| {
                        cx.stop_propagation();
                        app.open_skill_details(id, cx);
                    }),
                );
        (details_el, primary_el)
    }

    fn skill_is_added(&self, id: &str) -> bool {
        self.skills
            .installed
            .iter()
            .any(|skill| skill.id.slug == id || skill.name == id)
    }

    fn add_skill(&mut self, id: &'static str, cx: &mut Context<'_, Self>) {
        let Some(skill) = skill_by_id(id) else {
            return;
        };
        if skill.required_plan.level() > self.prefs.plan.level() {
            self.activate_dialog(
                crate::app::state::ActiveDialog::SkillUnlock(id),
                cx,
            );
            return;
        }
        if let Some(installed) = self
            .skills
            .installed
            .iter()
            .find(|item| item.id.owner_handle == "flowy" && item.id.slug == id)
            .cloned()
        {
            self.try_installed_skill(&installed, cx);
        }
    }

    fn try_skill(&mut self, id: &'static str, cx: &mut Context<'_, Self>) {
        if let Some(installed) = self
            .skills
            .installed
            .iter()
            .find(|item| item.id.owner_handle == "flowy" && item.id.slug == id)
            .cloned()
        {
            self.try_installed_skill(&installed, cx);
        }
    }

    pub(super) fn open_skill_details(
        &mut self,
        id: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(skill) = skill_by_id(id) else {
            return;
        };
        if let Some(url) = skill.details_url {
            cx.open_url(url);
            return;
        }
        self.activate_dialog(
            crate::app::state::ActiveDialog::SkillDocs(id),
            cx,
        );
    }

    fn close_skill_unlock(&mut self, cx: &mut Context<'_, Self>) {
        let id = self.active_dialog.skill().unwrap_or("");
        if id.is_empty() {
            self.active_dialog = crate::app::state::ActiveDialog::None;
        } else {
            self.active_dialog = crate::app::state::ActiveDialog::Skill(id);
        }
        cx.notify();
    }

    fn close_skill_docs(&mut self, cx: &mut Context<'_, Self>) {
        self.close_skill_unlock(cx);
    }

    pub(in crate::app) fn skill_unlock_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        theme::ModalShell::new(
            "skill-unlock-card",
            self.t("skills.unlock_title"),
        )
        .layer_id("skill-unlock-layer")
        .stacked(true)
        .size(theme::ModalSize::Compact)
        .debug_selector("skill-unlock-card")
        .title(self.t("skills.unlock_title"))
        .close_button(
            self.t("ui.close"),
            cx.listener(|app, _event, _window, cx| {
                app.close_skill_unlock(cx);
            }),
        )
        .scrollable(false)
        .body(
            div()
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.multiline_line_height())
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(self.t("skills.unlock_body")),
        )
        .footer_leading(
            theme::Button::new("cancel-skill-unlock", self.t("more.cancel"))
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Medium)
                .min_width(px(72.))
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.close_skill_unlock(cx);
                    }),
                ),
        )
        .footer(
            theme::Button::new("upgrade-skill-unlock", self.t("model.upgrade"))
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Medium)
                .min_width(px(72.))
                .render(
                    &self.theme,
                    cx.listener(|app, _event, _window, cx| {
                        app.close_skill_unlock(cx);
                        app.note("notice.upgrade_later", cx);
                    }),
                ),
        )
        .render(&self.theme, &self.ui, cx)
    }

    pub(in crate::app) fn skill_docs_layer(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = self.active_dialog.skill().unwrap_or("");
        let skill = skill_by_id(id);
        let title = skill.map_or_else(
            || self.t("skills.details"),
            |skill| self.t(skill.title),
        );
        let body = skill.map_or_else(String::new, |skill| {
            let command = skill.command;
            let detail = self.t(skill.body);
            let hint = self.tf("skills.details_body", &[("command", command)]);
            format!("{detail}\n\n{hint}")
        });
        theme::ModalShell::new("skill-docs-card", title.clone())
            .layer_id("skill-docs-layer")
            .stacked(true)
            .size(theme::ModalSize::Compact)
            .debug_selector("skill-docs-card")
            .title(title)
            .close_button(
                self.t("ui.close"),
                cx.listener(|app, _event, _window, cx| {
                    app.close_skill_docs(cx);
                }),
            )
            .scroll_a11y_label(self.t("a11y.scroll_skill_dialog"))
            .body_max_height(px(420.))
            .body(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(body),
            )
            .render(&self.theme, &self.ui, cx)
    }

    fn skill_prompt_row(
        &self,
        index: usize,
        prompt: &'static str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = SharedString::from(format!("skill-prompt-{index}"));
        let hover_border = self.theme.control_border_hover();
        let hover_bg = self.theme.soft();
        theme::interactive(id, self.t(prompt), &self.theme)
            .w_full()
            .px_4()
            .py_3()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .hover(move |row| row.border_color(hover_border).bg(hover_bg))
            .flex()
            .items_center()
            .gap_3()
            .child(
                theme::icons::square_pen()
                    .size(px(16.))
                    .text_color(self.theme.muted()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.ink())
                    .whitespace_normal()
                    .child(self.t(prompt)),
            )
            .on_click(cx.listener(move |app, _event, _window, cx| {
                cx.stop_propagation();
                app.active_dialog = crate::app::state::ActiveDialog::None;
                app.section = crate::app::Section::Studio;
                app.fill_prompt_key(prompt, cx);
            }))
    }
}

fn skill_hero(skill: &Skill, theme: &theme::ResolvedTheme) -> impl IntoElement {
    div()
        .size(px(112.))
        .rounded(theme.radius_card())
        .bg(rgb(skill.tint))
        .shadow_md()
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(skill_mark(skill, theme, 28.))
}

fn skill_mark(
    skill: &Skill,
    theme: &theme::ResolvedTheme,
    size: f32,
) -> impl IntoElement {
    let light = skill.tint == 0x00e8_e4dc || skill.tint == 0x00f2_c94c;
    div()
        .text_size(px(size))
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(if light {
            theme.ink()
        } else {
            theme.library_on_file()
        })
        .child(skill.mark.to_string())
}
