use super::FlowyApp;
use flowy_ui as ui;
use gpui::{Context, div, prelude::*, px};

pub(super) fn card(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let theme = app.theme;
    let title = app.t("more.import_card");
    let description = app.t("more.import_card_body");
    ui::ObjectCard::new(title.clone())
        .description(description.clone())
        .icon(memory_icon(px(18.)))
        .trailing(
            ui::icons::chevron_right()
                .size(px(16.))
                .text_color(theme.muted()),
        )
        .render_interactive(
            "import-memory-card",
            title,
            &theme,
            cx.listener(|app, _, _, cx| app.open_import(cx)),
        )
        .aria_description(description)
}

pub(super) fn footer(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    div().flex().child(
        ui::Button::new("open-import-memory", app.t("more.import"))
            .variant(ui::ControlVariant::Secondary)
            .icon(memory_icon(px(16.)))
            .render(
                &app.theme,
                cx.listener(|app, _, _, cx| app.open_import(cx)),
            ),
    )
}

fn memory_icon(size: gpui::Pixels) -> ui::icons::Icon {
    ui::icons::layout_grid().size(size)
}
