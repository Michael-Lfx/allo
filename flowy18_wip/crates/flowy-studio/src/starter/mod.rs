//! Home starter suggestions with non-empty draft guard and optional
//! installed-Skill inline token pre-mounting.

pub mod catalog;

use crate::panel::StudioPanel;
use catalog::{CURATED, Starter};
use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, Context, FontWeight, IntoElement, SharedString,
    Window, div, prelude::*, px,
};

impl StudioPanel {
    /// Four calm one-click starter cards directly below the Home composer.
    pub fn starter_section(
        &self,
        _window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut row = div()
            .id("home-starters")
            // `w_full` collapses inside a centred flex row; `flex_1` takes the
            // width from the parent, which is what makes the row responsive.
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .flex()
            .flex_wrap()
            .justify_center()
            .items_center()
            .gap(self.theme.space(8.));
        for (index, starter) in CURATED.iter().enumerate() {
            row = row.child(self.starter_pill(starter, index, cx));
        }
        row
    }

    fn starter_pill(
        &self,
        starter: &Starter,
        index: usize,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let index_u64 = index as u64;
        let confirming = self.starter_confirm == Some(index);
        let title = if confirming {
            self.t("home.starter_confirm_replace")
        } else {
            self.t(starter.title_key)
        };
        let prompt = self.t(starter.prompt_key);
        let skill_hint = starter.skill_hint;
        let scale = crate::motion::travel_scale(self.theme.motion_policy());
        let delay =
            crate::motion::stagger(index_u64, 24, crate::motion::MODERATE);
        let soft = self.theme.soft();
        let hover_border = self.theme.control_border_hover();
        let starter_ink = self.theme.starter_ink();
        let icon_muted = if confirming {
            self.theme.status_attention()
        } else {
            self.theme.muted()
        };
        let hover_group =
            SharedString::from(format!("home-starter-pill-{index}"));
        let helper_size = self.theme.helper_size();
        // Constant `FontWeight::MEDIUM` at rest and on hover avoids horizontal
        // text-width reflow jitter when the pointer crosses chips.
        let pill = theme::interactive(
            ("home-starter-pill", index_u64),
            SharedString::from(title.clone()),
            &self.theme,
        )
        .debug_selector(move || format!("home-starter-pill-{index}"))
        .group(hover_group.clone())
        .px(self.theme.space(12.))
        .py(self.theme.space(8.))
        .rounded(self.theme.radius_card())
        .border_1()
        .border_color(if confirming {
            self.theme.status_attention().opacity(0.65)
        } else {
            self.theme.hairline()
        })
        .bg(if confirming {
            self.theme.status_attention_bg()
        } else {
            self.theme.card()
        })
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .font_weight(FontWeight::MEDIUM)
        .text_color(if confirming {
            self.theme.status_attention()
        } else {
            self.theme.ink()
        })
        .cursor_pointer()
        .hover(move |style| {
            style
                .bg(soft)
                .border_color(hover_border)
                .text_color(starter_ink)
        })
        .child(
            theme::icons::sparkles()
                .size(px(12.))
                .flex_none()
                .text_color(icon_muted)
                .group_hover(hover_group, move |style| {
                    style.text_color(starter_ink)
                }),
        )
        .child(title)
        .on_click(cx.listener(move |panel, _, _, cx| {
            // Picking fills the prompt for review (never sends), guarding any
            // non-empty draft behind an explicit second confirmation click.
            panel.request_fill_starter(index, prompt.clone(), skill_hint, cx);
        }));
        if scale <= 0.0 {
            return pill.into_any_element();
        }
        pill.with_animation(
            ("home-starter-pill-enter", index_u64),
            Animation::new(crate::motion::MODERATE).with_easing(
                crate::motion::delayed(delay, crate::motion::out_quint()),
            ),
            move |el, delta| {
                el.opacity(delta).relative().top(px(
                    crate::motion::ENTER_OFFSET * scale * (1.0 - delta),
                ))
            },
        )
        .into_any_element()
    }

    pub(crate) fn has_non_empty_composer_draft(&self, cx: &gpui::App) -> bool {
        if let Some(pending) = self.pending_prompt_content()
            && (!pending.text().trim().is_empty()
                || !pending.tokens().is_empty())
        {
            return true;
        }
        let editor = self.prompt.read(cx);
        !editor.value().trim().is_empty() || !editor.tokens().is_empty()
    }

    pub(crate) fn find_matching_installed_skill(
        &self,
        hint: &str,
    ) -> Option<crate::ports::SkillChip> {
        let prefix = format!("{hint}@");
        self.installed_skills
            .iter()
            .find(|chip| chip.id == hint || chip.id.starts_with(&prefix))
            .cloned()
    }

    /// Fills the composer from a Home Starter pill. If the composer already
    /// holds a non-empty draft, the first click arms confirmation without
    /// modifying the draft; a second click on the same Starter replaces it and
    /// optionally mounts the Starter's installed Skill inline token.
    pub(crate) fn request_fill_starter(
        &mut self,
        index: usize,
        prompt: String,
        skill_hint: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.has_non_empty_composer_draft(cx)
            && self.starter_confirm != Some(index)
        {
            self.starter_confirm = Some(index);
            cx.notify();
            return;
        }
        self.starter_confirm = None;
        self.home_sparkle_epoch = self.home_sparkle_epoch.wrapping_add(1);
        if let Some(hint) = skill_hint
            && let Some(skill) = self.find_matching_installed_skill(hint)
        {
            let content = self.composer.update(cx, |composer, _| {
                composer.prepare_skill_prefill_content(&skill, &prompt)
            });
            self.set_prompt_content(content, cx);
            return;
        }
        self.fill_prompt(&prompt, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::{StudioConfig, StudioPanel};
    use flowy_agent::{LlmConfig, Model, Plan};
    use flowy_i18n::I18n;
    use flowy_ui::UiContext;
    use gpui::{Entity, TestAppContext};
    use std::path::PathBuf;

    fn test_panel(
        cx: &mut TestAppContext,
        name: &str,
    ) -> (Entity<StudioPanel>, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "flowy-studio-starter-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("temp dir");
        let (panel, _) = cx.add_window_view(|window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            StudioPanel::new(
                StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: Model::Lite,
                    plan: Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root: root.clone(),
                    drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                    llm: LlmConfig {
                        api_key: None,
                        base_url: String::new(),
                        model: String::new(),
                        provider: String::new(),
                        ..LlmConfig::default()
                    },
                },
                ui,
                window,
                cx,
            )
        });
        (panel, root)
    }

    #[gpui::test]
    fn non_empty_draft_guard_requires_explicit_second_click_and_mounts_skill(
        cx: &mut TestAppContext,
    ) {
        let (panel, root) = test_panel(cx, "guard");
        panel.update(cx, |panel, cx| {
            panel.set_installed_skills(
                vec![crate::ports::SkillChip {
                    id: "flowy/excel@1.0.0".into(),
                    title: "Excel".into(),
                    summary: "Spreadsheets".into(),
                    official: true,
                }],
                cx,
            );
            // Empty draft -> single click fills immediately and mounts matching skill.
            panel.request_fill_starter(
                1,
                "starter csv".into(),
                Some("flowy/excel"),
                cx,
            );
            let pending = panel
                .pending_prompt_content()
                .expect("queued rich skill content");
            assert_eq!(pending.tokens().len(), 1);
            assert!(pending.text().ends_with("starter csv"));

            // Non-empty draft -> first click arms confirmation without overwriting.
            panel.fill_prompt("my existing draft", cx);
            panel.request_fill_starter(0, "starter zero".into(), None, cx);
            assert_eq!(panel.starter_confirm, Some(0));
            assert_eq!(panel.prompt_text(cx), "my existing draft");

            // Clicking a different starter switches guard without overwriting.
            panel.request_fill_starter(2, "starter two".into(), None, cx);
            assert_eq!(panel.starter_confirm, Some(2));
            assert_eq!(panel.prompt_text(cx), "my existing draft");

            // Explicit second click on the same armed starter replaces draft cleanly.
            panel.request_fill_starter(2, "starter two".into(), None, cx);
            assert_eq!(panel.starter_confirm, None);
            assert_eq!(panel.prompt_text(cx), "starter two");
        });
        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn home_limits_starters_to_four_calm_pills() {
        assert_eq!(CURATED.len(), 4);
    }
}
