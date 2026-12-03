use super::{FlowyApp, Tab};
use flowy_ui as ui;
use gpui::{Context, Window, div, prelude::*, px};

mod memory;
mod profile;
mod tabs;

const CONTENT_WIDTH: f32 = 768.;
const CONTENT_INSET: f32 = 32.;

impl FlowyApp {
    pub(super) fn personal_canvas(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let selected = self.persona.tab;
        let tabs = tabs::render(self, window, cx);

        let panel = div()
            .id(match selected {
                Tab::Profile => "personal-profile-panel",
                Tab::Knowledge => "personal-knowledge-panel",
            })
            .role(gpui::Role::TabPanel)
            .pt_6();
        let panel = match selected {
            Tab::Profile => panel
                .aria_label(self.t("more.profile"))
                .flex()
                .flex_col()
                .gap_6()
                .child(memory::card(self, cx))
                .child(profile::form(self, cx)),
            Tab::Knowledge => panel
                .aria_label(self.t("more.knowledge"))
                .child(self.knowledge_pane(cx)),
        };

        let local_notice = ui::notice(
            "personalization-local-only-notice",
            self.t("more.local_only_notice"),
            ui::NoticeKind::Info,
            &self.theme,
        )
        .aria_label(self.t("more.local_only_notice"))
        .debug_selector(|| "personalization-local-only-notice".to_owned())
        .border_1()
        .border_color(self.theme.hairline());

        div()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .flex()
            .flex_col()
            .child(self.section_top_bar(
                "more-top-bar",
                self.t("more.personal"),
                None,
                cx,
            ))
            .child(
                ui::scroll_area("more-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_personalization"))
                    .flex_1()
                    .min_h_0()
                    .child(
                        content_column()
                            .pt_4()
                            .pb_6()
                            .child(div().pb_4().child(local_notice))
                            .child(tabs)
                            .child(panel),
                    ),
            )
            .when(selected == Tab::Profile, |page| {
                page.child(
                    content_column()
                        .flex_shrink_0()
                        .pb_6()
                        .child(memory::footer(self, cx)),
                )
            })
    }
}

fn content_column() -> gpui::Div {
    div()
        .w_full()
        .min_w_0()
        .max_w(px(CONTENT_INSET.mul_add(2., CONTENT_WIDTH)))
        .mx_auto()
        .px(px(CONTENT_INSET))
}
