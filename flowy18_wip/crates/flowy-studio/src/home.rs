//! Home (Fresh Desk) stage rendering, Sparkle focus/click greeting & 3x easter
//! egg, and background-resume pill.

use chrono::Timelike as _;
use flowy_ui as theme;
use gpui::{Context, Window, div, prelude::*, px};

impl crate::panel::StudioPanel {
    pub(crate) fn cycle_home_sparkle(&mut self, cx: &mut Context<'_, Self>) {
        self.home_sparkle_clicks = (self.home_sparkle_clicks + 1) % 4;
        self.home_sparkle_epoch = self.home_sparkle_epoch.wrapping_add(1);
        self.home_greeting_epoch = self.home_greeting_epoch.wrapping_add(1);
        cx.notify();
    }

    pub(crate) fn bump_home_sparkle(&mut self, cx: &mut Context<'_, Self>) {
        self.home_sparkle_epoch = self.home_sparkle_epoch.wrapping_add(1);
        cx.notify();
    }

    fn home_greeting_title(&self) -> String {
        match self.home_sparkle_clicks {
            1 => {
                let hour = chrono::Local::now().hour();
                let key = match hour {
                    5..=11 => "home.greeting_morning",
                    12..=17 => "home.greeting_afternoon",
                    18..=22 => "home.greeting_evening",
                    _ => "home.greeting_night",
                };
                self.t(key)
            }
            3 => self.t("home.sparkle_easter_egg"),
            _ => self.t("home.title"),
        }
    }

    pub(crate) fn home_stage(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        // The width is left to flex: this column takes whatever the drawer
        // leaves, so an open drawer shrinks it without any pixel math.
        theme::scroll_area("studio-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_home_stage"))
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
                    .pt(self.theme.space(64.))
                    .pb(self.theme.space(32.))
                    .gap(self.theme.space(16.))
                    // Each block centres itself; a parent `items_center`
                    // would collapse `w_full` children to their content.
                    .child(
                        div()
                            .w_full()
                            .px(self.theme.space(32.))
                            .flex()
                            .justify_center()
                            .child(self.home_hero(cx)),
                    )
                    .child(self.composer.clone())
                    .child(
                        div()
                            .w_full()
                            .px(self.theme.space(32.))
                            .flex()
                            .justify_center()
                            .child(self.starter_section(window, cx)),
                    ),
            )
    }

    fn home_hero(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let title = self.home_greeting_title();
        let bg_pill = self.router_bg_pill_summary();
        let hero_metrics =
            self.theme.title_metrics(theme::TitleLevel::Hero, px(1280.));
        let policy = self.theme.motion_policy();
        let easter_egg_active = self.home_sparkle_clicks == 3;
        let sparkle_icon = theme::icons::sparkles().size(px(16.)).text_color(
            if easter_egg_active {
                self.theme.status_attention()
            } else {
                self.theme.assistant_badge_fg()
            },
        );
        let sparkle_el = if self.home_sparkle_epoch > 0 {
            theme::motion::sparkle_nod(
                ("home-sparkle-nod", self.home_sparkle_epoch),
                policy,
                sparkle_icon,
            )
        } else {
            sparkle_icon.into_any_element()
        };
        let title_el = if self.home_greeting_epoch > 0 {
            theme::motion::text_crossfade(
                ("home-greeting-fade", self.home_greeting_epoch),
                policy,
                title.clone(),
            )
        } else {
            title.clone().into_any_element()
        };

        div()
            // `w_full` collapses inside a centred flex row; `flex_1` takes the
            // width from the parent so narrow windows stay responsive.
            .flex_1()
            .min_w_0()
            .max_w(px(crate::STAGE_MAX_W))
            .flex()
            .flex_col()
            .items_center()
            .gap(self.theme.space(12.))
            .child(
                theme::interactive(
                    "home-sparkle-badge",
                    title.clone(),
                    &self.theme,
                )
                .debug_selector(|| "home-sparkle-badge".to_owned())
                .size(px(36.))
                .rounded(self.theme.radius_tile())
                .border_1()
                .border_color(if easter_egg_active {
                    self.theme.status_attention().opacity(0.55)
                } else {
                    self.theme.assistant_badge_bg()
                })
                .bg(self.theme.assistant_badge_bg())
                .text_color(self.theme.assistant_badge_fg())
                .cursor_pointer()
                .hover(|s| s.opacity(0.92))
                .flex()
                .items_center()
                .justify_center()
                .child(sparkle_el)
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.cycle_home_sparkle(cx);
                })),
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
                        self.theme.starter_ink()
                    } else {
                        self.theme.ink()
                    })
                    .text_center()
                    .child(title_el),
            )
            .child(
                div()
                    .max_w(px(520.))
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .text_center()
                    .whitespace_normal()
                    .child(crate::selectable::label(self.t("home.subtitle"))),
            )
            .when_some(bg_pill, |hero, summary| {
                hero.child(self.home_desk_resume(summary, cx))
            })
    }

    fn home_desk_resume(
        &self,
        summary: crate::router_works::BgPillSummary,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let resume_label = self.t("home.desk_resume");
        let is_attention =
            summary.tone == crate::router_works::BgPillTone::Attention;
        let dot_color = if is_attention {
            self.theme.status_attention()
        } else {
            self.theme.status_active()
        };
        let badge_bg = if is_attention {
            self.theme.status_attention_bg()
        } else {
            self.theme.status_active_bg()
        };
        let border_color = if is_attention {
            self.theme.status_attention().opacity(0.45)
        } else {
            self.theme.control_border()
        };
        let hover_border = if is_attention {
            border_color
        } else {
            self.theme.control_border_hover()
        };
        let count_label = summary.label;
        let dot_el = crate::motion::live_dot(
            "home-desk-resume-dot",
            dot_color,
            self.theme.motion_policy(),
        );
        theme::anchor_trigger(
            theme::interactive(
                "home-desk-resume",
                resume_label.clone(),
                &self.theme,
            )
            // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
            // `Action::Expand`, so keeping a plain button stays clickable via Windows UIA.
            .mt(self.theme.space(4.))
            .px(self.theme.space(12.))
            .py(self.theme.space(4.))
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(border_color)
            .bg(self.theme.pill_surface())
            .shadow_sm()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .cursor_pointer()
            .hover(move |pill| {
                pill.bg(self.theme.soft()).border_color(hover_border)
            })
            .on_click(cx.listener(|panel, _event, _window, cx| {
                panel.toggle_bg_tasks(cx);
            }))
            .child(dot_el)
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.ink())
                    .child(resume_label),
            )
            .child(
                div()
                    .px(self.theme.space(8.))
                    .py(px(1.))
                    .rounded(self.theme.radius_pill())
                    .bg(badge_bg)
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(dot_color)
                    .child(count_label),
            )
            .child(
                div().flex_none().text_color(self.theme.muted()).child(
                    if self.is_bg_tasks_open() {
                        theme::icons::chevron_up().size(px(12.))
                    } else {
                        theme::icons::chevron_down().size(px(12.))
                    },
                ),
            ),
            "bg-tasks-trigger",
            &self.ui,
        )
    }
}
