//! Home starter suggestions with non-empty draft guard and optional
//! installed-Skill inline token pre-mounting.

pub mod catalog;

use std::sync::Arc;

use catalog::{CURATED, Starter};
use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{
    Animation, AnimationExt, App, FontWeight, IntoElement, SharedString,
    Window, div, prelude::*, px,
};

/// Callback invoked when the user clicks one of the Home starter pills.
pub type StarterSelectHandler = Arc<
    dyn Fn(usize, String, Option<&'static str>, &mut Window, &mut App)
        + 'static,
>;

/// Matches a starter's optional skill hint (`"flowy/excel"`) against installed
/// skills by exact id or versioned `"<hint>@..."` prefix.
#[must_use]
pub fn find_matching_installed_skill<'a>(
    installed_skills: &'a [crate::ports::SkillChip],
    skill_hint: &str,
) -> Option<&'a crate::ports::SkillChip> {
    let prefix = format!("{skill_hint}@");
    installed_skills
        .iter()
        .find(|chip| chip.id == skill_hint || chip.id.starts_with(&prefix))
}

/// Four calm one-click starter cards directly below the Home composer.
#[derive(IntoElement)]
pub struct StarterSectionView {
    pub confirming_index: Option<usize>,
    pub i18n: flowy_i18n::I18n,
    pub on_select: StarterSelectHandler,
}

impl StarterSectionView {
    fn starter_pill(
        &self,
        starter: &Starter,
        index: usize,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let index_u64 = index as u64;
        let confirming = self.confirming_index == Some(index);
        let title = if confirming {
            self.i18n.t("home.starter_confirm_replace")
        } else {
            self.i18n.t(starter.title_key)
        };
        let prompt = self.i18n.t(starter.prompt_key);
        let skill_hint = starter.skill_hint;
        let scale = crate::motion::travel_scale(theme.motion_policy());
        let delay =
            crate::motion::stagger(index_u64, 24, crate::motion::MODERATE);
        let soft = theme.hover_bg();
        let hover_border = theme.control_border_hover();
        let starter_ink = theme.starter_ink();
        let icon_muted = if confirming {
            theme.status_attention()
        } else {
            theme.muted()
        };
        let hover_group =
            SharedString::from(format!("home-starter-pill-{index}"));
        let helper_size = theme.helper_size();
        let on_select = Arc::clone(&self.on_select);
        // Constant `FontWeight::MEDIUM` at rest and on hover avoids horizontal
        // text-width reflow jitter when the pointer crosses chips.
        let pill = theme::interactive(
            ("home-starter-pill", index_u64),
            SharedString::from(title.clone()),
            &theme,
        )
        .debug_selector(move || format!("home-starter-pill-{index}"))
        .group(hover_group.clone())
        .px(theme.space(12.))
        .py(theme.space(8.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(if confirming {
            theme.status_attention().opacity(0.65)
        } else {
            theme.hairline()
        })
        .bg(if confirming {
            theme.status_attention_bg()
        } else {
            theme.card()
        })
        .flex()
        .items_center()
        .gap(theme.space(8.))
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .font_weight(FontWeight::MEDIUM)
        .text_color(if confirming {
            theme.status_attention()
        } else {
            theme.ink()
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
        .on_click(move |_, window, cx| {
            // Picking fills the prompt for review (never sends), guarding any
            // non-empty draft behind an explicit second confirmation click.
            on_select(index, prompt.clone(), skill_hint, window, cx);
        });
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
}

impl RenderOnce for StarterSectionView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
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
            .gap(theme.space(8.));
        for (index, starter) in CURATED.iter().enumerate() {
            row = row.child(self.starter_pill(starter, index, theme));
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::StudioPanel;
    use flowy_ui::UiContext;
    use gpui::{Entity, TestAppContext};
    use std::path::PathBuf;

    fn test_panel(
        cx: &mut TestAppContext,
        name: &str,
    ) -> (Entity<StudioPanel>, PathBuf) {
        let root =
            crate::test_support::temp_test_path(&format!("starter-{name}"));
        std::fs::create_dir_all(&root).expect("temp dir");
        let (panel, _) = cx.add_window_view(|window, cx| {
            let ui =
                UiContext::new(flowy_ui::ThemeOptions::default(), false, cx);
            StudioPanel::new(
                crate::test_support::test_studio_config(root.clone()),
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
                    argument_hint: None,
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
