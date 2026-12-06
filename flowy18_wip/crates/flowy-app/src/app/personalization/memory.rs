use super::FlowyApp;
use flowy_ui as ui;
use flowy_ui::prelude::*;
use gpui::{Context, div, prelude::*, px};

pub(super) fn card(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    let theme = app.theme;
    let title = app.t("more.import_card");
    let description = app.t("more.import_card_body");
    ui::ObjectCard::new(title.clone())
        .id("import-memory-card")
        .a11y_label(title)
        .description(description.clone())
        .aria_description(description)
        .icon(memory_icon(px(18.)))
        .trailing(
            ui::icons::chevron_right()
                .size(px(16.))
                .text_color(theme.muted()),
        )
        .on_click(cx.listener(|app, _, _, cx| app.open_import(cx)))
}

pub(super) fn footer(
    app: &FlowyApp,
    cx: &Context<'_, FlowyApp>,
) -> impl IntoElement {
    div().flex().child(
        ui::Button::new("open-import-memory", app.t("more.import"))
            .secondary()
            .icon(memory_icon(px(16.)))
            .on_click(cx.listener(|app, _, _, cx| app.open_import(cx))),
    )
}

fn memory_icon(size: gpui::Pixels) -> ui::icons::Icon {
    ui::icons::layout_grid().size(size)
}
