use flowy_ui::{self as ui, icons};
use gpui::{Context, FontWeight, div, prelude::*, px};

use crate::panel::StudioPanel;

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

impl StudioPanel {
    pub(crate) fn automation_canvas(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.automation_top_bar(cx))
            .children(self.render_notice_banner())
            .child(
                ui::scroll_area("automation-welcome", &self.theme)
                    .a11y_label(self.t("a11y.scroll_automation_canvas"))
                    .debug_selector(|| "automation-welcome".to_owned())
                    .flex_1()
                    .min_h_0()
                    .viewport_style({
                        let pad_x = self.theme.space(28.);
                        move |s| s.px(pad_x)
                    })
                    .child(
                        div()
                            .w_full()
                            .max_w(px(920.))
                            .mx_auto()
                            .pt(self.theme.space(48.))
                            .pb(self.theme.space(48.))
                            .flex()
                            .flex_col()
                            .child(self.automation_welcome()),
                    ),
            )
    }

    fn automation_welcome(&self) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_size(px(34.))
                    .line_height(px(43.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(crate::selectable::label(self.t("auto.hero"))),
            )
            .child(
                div()
                    .mt(self.theme.space(8.))
                    .text_base()
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(self.t("auto.lead"))),
            )
            .child(
                div()
                    .mt(self.theme.space(32.))
                    .flex()
                    .flex_wrap()
                    .gap(self.theme.space(16.))
                    .children(
                        [LaunchMode::Schedule, LaunchMode::Trigger]
                            .map(|mode| self.automation_overview_card(mode)),
                    ),
            )
            .child(
                div().mt(self.theme.space(24.)).child(
                    ui::notice(
                        "automation-welcome-note",
                        self.t("auto.later"),
                        ui::NoticeKind::Info,
                        &self.theme,
                    )
                    .border_1()
                    .border_color(self.theme.hairline()),
                ),
            )
    }

    fn automation_overview_card(&self, mode: LaunchMode) -> impl IntoElement {
        let card_radius = self.theme.radius_card();
        div()
            .flex_1()
            .flex_basis(px(280.))
            .min_w_0()
            .rounded(card_radius)
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .overflow_hidden()
            .child(
                div()
                    .min_h(px(204.))
                    .flex()
                    .flex_col()
                    .justify_center()
                    .rounded_t(card_radius)
                    .bg(self.theme.soft())
                    .p(self.theme.space(20.))
                    .child(match mode {
                        LaunchMode::Schedule => {
                            self.calendar_preview().into_any_element()
                        }
                        LaunchMode::Trigger => {
                            self.trigger_preview().into_any_element()
                        }
                    }),
            )
            .child(
                div()
                    .p(self.theme.space(20.))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(crate::selectable::label(
                                self.t(mode.title()),
                            )),
                    )
                    .child(
                        div().text_sm().text_color(self.theme.muted()).child(
                            crate::selectable::label(
                                self.t(mode.description()),
                            ),
                        ),
                    ),
            )
    }

    fn calendar_preview(&self) -> impl IntoElement {
        let colors = self.theme.control_colors(ui::ControlVariant::Primary);
        Self::automation_diagram()
            .child(
                div()
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.card())
                    .p(self.theme.space(10.))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(self.diagram_label(icons::clock(), "auto.month"))
                    .child(div().flex().gap(self.theme.space(2.)).children(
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
                                            d.text_color(self.theme.muted())
                                        })
                                        .child(day.to_string()),
                                )
                        }),
                    )),
            )
            .child(self.diagram_connector())
            .child(self.diagram_node(icons::file_plus(), "auto.schedule_file"))
    }

    fn trigger_preview(&self) -> impl IntoElement {
        Self::automation_diagram()
            .child(self.diagram_node(icons::mail(), "auto.mail_saved"))
            .child(self.diagram_connector())
            .child(self.diagram_node(icons::square_pen(), "auto.mail_task"))
    }

    fn automation_diagram() -> gpui::Div {
        div().w_full().max_w(px(312.)).mx_auto().flex().flex_col()
    }

    fn diagram_connector(&self) -> impl IntoElement {
        div().h(px(22.)).pl(px(12.)).flex().items_center().child(
            icons::chevron_down()
                .size(px(16.))
                .text_color(self.theme.muted()),
        )
    }

    fn diagram_node(
        &self,
        icon: icons::Icon,
        label: &'static str,
    ) -> impl IntoElement {
        div()
            .min_h(px(38.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.card())
            .px(self.theme.space(10.))
            .py(self.theme.space(7.))
            .flex()
            .items_center()
            .child(self.diagram_label(icon, label))
    }

    fn diagram_label(
        &self,
        icon: icons::Icon,
        label: &'static str,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .min_w_0()
            .child(
                icon.size(px(15.))
                    .flex_shrink_0()
                    .text_color(self.theme.ink()),
            )
            .child(
                div()
                    .min_w_0()
                    .text_sm()
                    .child(crate::selectable::label(self.t(label))),
            )
    }
}
