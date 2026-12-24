//! Home (Fresh Desk) stage rendering, Sparkle focus/click greeting & 3x easter
//! egg, and background-resume pill.

use std::sync::Arc;

use chrono::Timelike as _;
use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{AnyElement, App, Entity, IntoElement, Window, div, prelude::*, px};

/// Callback invoked for Home stage interactive triggers (Sparkle badge and
/// background-resume pill).
pub type HomeActionCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Encapsulated state for the Home hero Sparkle badge and animated greeting.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HomeHeroState {
    pub sparkle_clicks: u8,
    pub sparkle_epoch: u64,
    pub greeting_epoch: u64,
}

impl HomeHeroState {
    pub const fn cycle_sparkle(&mut self) {
        self.sparkle_clicks = (self.sparkle_clicks + 1) % 4;
        self.sparkle_epoch = self.sparkle_epoch.wrapping_add(1);
        self.greeting_epoch = self.greeting_epoch.wrapping_add(1);
    }

    pub const fn bump_sparkle(&mut self) {
        self.sparkle_epoch = self.sparkle_epoch.wrapping_add(1);
    }

    pub const fn reset_clicks(&mut self) {
        self.sparkle_clicks = 0;
    }

    #[must_use]
    pub fn greeting_key(&self) -> &'static str {
        match self.sparkle_clicks {
            1 => match chrono::Local::now().hour() {
                5..=11 => "home.greeting_morning",
                12..=17 => "home.greeting_afternoon",
                18..=22 => "home.greeting_evening",
                _ => "home.greeting_night",
            },
            3 => "home.sparkle_easter_egg",
            _ => "home.title",
        }
    }
}

/// Pure declarative Home (Fresh Desk) stage layout.
#[derive(IntoElement)]
pub struct HomeStageView {
    pub hero: HomeHeroState,
    pub composer: Entity<crate::composer::ComposerView>,
    /// Shown when the open draft is still on Home and must confirm its
    /// service path before the first send. Chat mounts the same banner itself.
    pub route_banner: Option<AnyElement>,
    pub starter_section: AnyElement,
    pub desk_resume_pill: Option<crate::router_works::BgPillSummary>,
    pub bg_tasks_open: bool,
    pub ui: flowy_ui::UiContext,
    pub i18n: flowy_i18n::I18n,
    pub on_cycle_sparkle: HomeActionCallback,
    pub on_toggle_bg_tasks: HomeActionCallback,
}

impl HomeStageView {
    fn home_hero(
        &self,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let title = self.i18n.t(self.hero.greeting_key());
        let hero_metrics =
            theme.title_metrics(theme::TitleLevel::Hero, px(1280.));
        let policy = theme.motion_policy();
        let easter_egg_active = self.hero.sparkle_clicks == 3;
        let sparkle_icon = theme::icons::sparkles().size(px(16.)).text_color(
            if easter_egg_active {
                theme.status_attention()
            } else {
                theme.assistant_badge_fg()
            },
        );
        let sparkle_el = if self.hero.sparkle_epoch > 0 {
            theme::motion::sparkle_nod(
                ("home-sparkle-nod", self.hero.sparkle_epoch),
                policy,
                sparkle_icon,
            )
        } else {
            sparkle_icon.into_any_element()
        };
        let title_el = if self.hero.greeting_epoch > 0 {
            theme::motion::text_crossfade(
                ("home-greeting-fade", self.hero.greeting_epoch),
                policy,
                title.clone(),
            )
        } else {
            title.clone().into_any_element()
        };
        let on_cycle = Arc::clone(&self.on_cycle_sparkle);
        let resume_el = self
            .desk_resume_pill
            .as_ref()
            .map(|summary| self.home_desk_resume(summary, theme));

        div()
            // `w_full` collapses inside a centred flex row; `flex_1` takes the
            // width from the parent so narrow windows stay responsive.
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .flex()
            .flex_col()
            .items_center()
            .gap(theme.space(12.))
            .child(
                theme::interactive("home-sparkle-badge", title.clone(), &theme)
                    .debug_selector(|| "home-sparkle-badge".to_owned())
                    .size(px(36.))
                    .rounded(theme.radius_tile())
                    .border_1()
                    .border_color(if easter_egg_active {
                        theme.status_attention().opacity(0.55)
                    } else {
                        theme.assistant_badge_bg()
                    })
                    .bg(theme.assistant_badge_bg())
                    .text_color(theme.assistant_badge_fg())
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.92))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(sparkle_el)
                    .on_click(move |_, window, cx| {
                        on_cycle(window, cx);
                    }),
            )
            .child(
                div()
                    .id("home-goal")
                    .role(gpui::Role::Heading)
                    .aria_level(1)
                    .aria_label(title)
                    .w_full()
                    .font(theme::ui_font())
                    .text_size(hero_metrics.size)
                    .line_height(hero_metrics.line_height)
                    .font_weight(hero_metrics.weight)
                    .text_color(if easter_egg_active {
                        theme.starter_ink()
                    } else {
                        theme.ink()
                    })
                    .text_center()
                    .child(title_el),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .font(theme::ui_font())
                    .text_size(theme.body_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.muted())
                    .text_center()
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.i18n.t("home.subtitle"),
                    )),
            )
            .children(resume_el)
    }

    fn home_desk_resume(
        &self,
        summary: &crate::router_works::BgPillSummary,
        theme: theme::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let resume_label = self.i18n.t("home.desk_resume");
        let is_attention =
            summary.tone == crate::router_works::BgPillTone::Attention;
        let dot_color = if is_attention {
            theme.status_attention()
        } else {
            theme.status_active()
        };
        let badge_bg = if is_attention {
            theme.status_attention_bg()
        } else {
            theme.status_active_bg()
        };
        let border_color = if is_attention {
            theme.status_attention().opacity(0.45)
        } else {
            theme.control_border()
        };
        let hover_border = if is_attention {
            border_color
        } else {
            theme.control_border_hover()
        };
        let count_label = summary.label.clone();
        let dot_el = crate::motion::live_dot(
            "home-desk-resume-dot",
            dot_color,
            theme.motion_policy(),
        );
        let on_toggle = Arc::clone(&self.on_toggle_bg_tasks);
        theme::anchor_trigger(
            theme::interactive(
                "home-desk-resume",
                resume_label.clone(),
                &theme,
            )
            // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
            // `Action::Expand`, so keeping a plain button stays clickable via Windows UIA.
            .mt(theme.space(4.))
            .px(theme.space(12.))
            .py(theme.space(4.))
            .rounded(theme.radius_pill())
            .border_1()
            .border_color(border_color)
            .bg(theme.pill_surface())
            .shadow_sm()
            .flex()
            .items_center()
            .gap(theme.space(8.))
            .cursor_pointer()
            .hover(move |pill| {
                pill.bg(theme.hover_bg()).border_color(hover_border)
            })
            .on_click(move |_, window, cx| {
                on_toggle(window, cx);
            })
            .child(dot_el)
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(theme.helper_size())
                    .text_color(theme.ink())
                    .child(resume_label),
            )
            .child(
                div()
                    .px(theme.space(8.))
                    .py(px(1.))
                    .rounded(theme.radius_pill())
                    .bg(badge_bg)
                    .font(theme::ui_font())
                    .text_size(theme.helper_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(dot_color)
                    .child(count_label),
            )
            .child(div().flex_none().text_color(theme.muted()).child(
                if self.bg_tasks_open {
                    theme::icons::chevron_up().size(px(12.))
                } else {
                    theme::icons::chevron_down().size(px(12.))
                },
            )),
            "bg-tasks-trigger",
            &self.ui,
        )
    }
}

impl RenderOnce for HomeStageView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let hero = self.home_hero(theme);
        let scroll_label = self.i18n.t("a11y.scroll_home_stage");
        // The width is left to flex: this column takes whatever the drawer
        // leaves, so an open drawer shrinks it without any pixel math.
        theme::scroll_area("studio-scroll", &theme)
            .a11y_label(scroll_label)
            .debug_selector(|| "studio-scroll".to_owned())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .viewport_style(|s| s.flex().flex_col())
            .child(
                div()
                    .w_full()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .pt(theme.space(64.))
                    .pb(theme.space(32.))
                    .gap(theme.space(16.))
                    // Each block centres itself; a parent `items_center`
                    // would collapse `w_full` children to their content.
                    .child(
                        div()
                            .w_full()
                            .px(theme.space(32.))
                            .flex()
                            .justify_center()
                            .child(hero),
                    )
                    .children(self.route_banner)
                    .child(self.composer)
                    .child(
                        div()
                            .w_full()
                            .px(theme.space(32.))
                            .flex()
                            .justify_center()
                            .child(self.starter_section),
                    ),
            )
    }
}
