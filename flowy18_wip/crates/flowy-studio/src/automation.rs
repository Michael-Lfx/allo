//! Automation welcome overview canvas shown when no live automation manager
//! page is active.

use flowy_ui::{self as ui, ActiveTheme as _, icons};
use gpui::{
    AnyElement, App, FontWeight, IntoElement, Window, div, prelude::*, px,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchMode {
    Schedule,
    Trigger,
}

impl LaunchMode {
    const fn title(self) -> &'static str {
        match self {
            Self::Schedule => "auto.schedule_title",
            Self::Trigger => "auto.trigger_title",
        }
    }

    const fn description(self) -> &'static str {
        match self {
            Self::Schedule => "auto.schedule_body",
            Self::Trigger => "auto.trigger_body",
        }
    }
}

/// Pure declarative welcome canvas for the Automation surface.
#[derive(IntoElement)]
pub struct AutomationWelcomeView {
    pub top_bar: AnyElement,
    pub notice_banner: Option<AnyElement>,
    pub i18n: flowy_i18n::I18n,
}

impl AutomationWelcomeView {
    fn automation_welcome(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(34.))
                    .line_height(px(43.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::selectable::label(self.i18n.t("auto.hero"))),
            )
            .child(
                div()
                    .mt(theme.space(8.))
                    .text_base()
                    .text_color(theme.muted())
                    .child(crate::selectable::label(self.i18n.t("auto.lead"))),
            )
            .child(
                div()
                    .mt(theme.space(32.))
                    .flex()
                    .flex_wrap()
                    .gap(theme.space(16.))
                    .children([LaunchMode::Schedule, LaunchMode::Trigger].map(
                        |mode| self.automation_overview_card(mode, theme),
                    )),
            )
            .child(
                ui::Notice::new(
                    "automation-welcome-note",
                    self.i18n.t("auto.later"),
                )
                .bordered()
                .mt(theme.space(24.)),
            )
    }

    fn automation_overview_card(
        &self,
        mode: LaunchMode,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let card_radius = theme.radius_card();
        div()
            .flex_1()
            .flex_basis(px(280.))
            .min_w_0()
            .rounded(card_radius)
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .overflow_hidden()
            .child(
                div()
                    .min_h(px(204.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .rounded_t(card_radius)
                    .bg(theme.soft())
                    .p(theme.space(20.))
                    .child(match mode {
                        LaunchMode::Schedule => {
                            self.calendar_preview(theme).into_any_element()
                        }
                        LaunchMode::Trigger => {
                            self.trigger_preview(theme).into_any_element()
                        }
                    }),
            )
            .child(
                div()
                    .p(theme.space(20.))
                    .flex()
                    .flex_col()
                    .gap(theme.space(6.))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::selectable::label(
                                self.i18n.t(mode.title()),
                            )),
                    )
                    .child(div().text_sm().text_color(theme.muted()).child(
                        crate::selectable::label(
                            self.i18n.t(mode.description()),
                        ),
                    )),
            )
    }

    fn calendar_preview(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        let colors = theme.control_colors(ui::ControlVariant::Primary);
        Self::automation_diagram()
            .child(
                div()
                    .rounded(theme.radius_control())
                    .bg(theme.card())
                    .p(theme.space(10.))
                    .flex()
                    .flex_col()
                    .gap(theme.space(8.))
                    .child(self.diagram_label(
                        icons::clock(),
                        "auto.month",
                        theme,
                    ))
                    .child(div().flex().gap(theme.space(2.)).children(
                        (23..=29).map(|day| {
                            let current = day == 25;
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .size(px(28.))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_sm()
                                        .when(current, |d| {
                                            d.bg(colors.background)
                                                .text_color(colors.foreground)
                                                .font_weight(
                                                    FontWeight::SEMIBOLD,
                                                )
                                        })
                                        .when(!current, |d| {
                                            d.text_color(theme.muted())
                                        })
                                        .child(day.to_string()),
                                )
                        }),
                    )),
            )
            .child(Self::diagram_connector(theme))
            .child(self.diagram_node(
                icons::file_plus(),
                "auto.schedule_file",
                theme,
            ))
    }

    fn trigger_preview(
        &self,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        Self::automation_diagram()
            .child(self.diagram_node(icons::mail(), "auto.mail_saved", theme))
            .child(Self::diagram_connector(theme))
            .child(self.diagram_node(
                icons::square_pen(),
                "auto.mail_task",
                theme,
            ))
    }

    fn automation_diagram() -> gpui::Div {
        div().w_full().max_w(px(312.)).mx_auto().flex().flex_col()
    }

    fn diagram_connector(theme: ui::ResolvedTheme) -> impl IntoElement + use<> {
        div().h(px(22.)).pl(px(12.)).flex().items_center().child(
            icons::chevron_down()
                .size(px(16.))
                .text_color(theme.muted()),
        )
    }

    fn diagram_node(
        &self,
        icon: icons::Icon,
        label: &'static str,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        div()
            .min_h(px(38.))
            .rounded(theme.radius_control())
            .bg(theme.card())
            .px(theme.space(10.))
            .py(theme.space(7.))
            .flex()
            .items_center()
            .child(self.diagram_label(icon, label, theme))
    }

    fn diagram_label(
        &self,
        icon: icons::Icon,
        label: &'static str,
        theme: ui::ResolvedTheme,
    ) -> impl IntoElement + use<> {
        div()
            .flex()
            .items_center()
            .gap(theme.space(8.))
            .min_w_0()
            .child(icon.size(px(15.)).flex_shrink_0().text_color(theme.ink()))
            .child(
                div()
                    .min_w_0()
                    .text_sm()
                    .child(crate::selectable::label(self.i18n.t(label))),
            )
    }
}

impl RenderOnce for AutomationWelcomeView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let welcome = self.automation_welcome(theme);
        let scroll_label = self.i18n.t("a11y.scroll_automation_canvas");
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.top_bar)
            .children(self.notice_banner)
            .child(
                ui::scroll_area("automation-welcome", &theme)
                    .a11y_label(scroll_label)
                    .debug_selector(|| "automation-welcome".to_owned())
                    .flex_1()
                    .min_h_0()
                    .viewport_style({
                        let pad_x = theme.space(28.);
                        move |s| s.px(pad_x)
                    })
                    .child(
                        div()
                            .w_full()
                            .max_w(px(920.))
                            .mx_auto()
                            .pt(theme.space(48.))
                            .pb(theme.space(48.))
                            .flex()
                            .flex_col()
                            .child(welcome),
                    ),
            )
    }
}
