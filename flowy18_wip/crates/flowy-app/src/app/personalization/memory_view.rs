//! Stateless Memory import triggers and Knowledge tab list view.

use flowy_ui as ui;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{App, Entity, FontWeight, Pixels, div, prelude::*, px};

use super::controller::PersonalizationController;
use crate::i18n::I18n;
use crate::persona::Knowledge;

pub(super) fn import_card(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> ui::ObjectCard {
    let title = i18n.t("more.import_card");
    let description = i18n.t("more.import_card_body");
    let target = controller.clone();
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
        .on_click(move |_event, _window, cx| {
            target.update(cx, PersonalizationController::request_open_import);
        })
}

pub(super) fn import_footer(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
) -> gpui::Div {
    let target = controller.clone();
    div().flex().child(
        ui::Button::new("open-import-memory", i18n.t("more.import"))
            .secondary()
            .icon(memory_icon(px(16.)))
            .on_click(move |_event, _window, cx| {
                target
                    .update(cx, PersonalizationController::request_open_import);
            }),
    )
}

pub(super) fn render_knowledge_pane(
    controller: &Entity<PersonalizationController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> gpui::Div {
    let add_target = controller.clone();
    let add_button = ui::Button::new("open-add-knowledge", i18n.t("more.add"))
        .primary()
        .icon(ui::icons::plus())
        .on_click(move |_event, _window, cx| {
            add_target.update(
                cx,
                PersonalizationController::request_open_knowledge_dialog,
            );
        });
    let mut pane = div()
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(div().flex().justify_end().child(add_button));
    let items = controller.read(cx).knowledge();
    if items.is_empty() {
        pane = pane.child(
            div()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.multiline_line_height())
                .text_color(theme.muted())
                .child(i18n.t("more.knowledge_empty")),
        );
    }
    for (index, item) in items.iter().enumerate() {
        pane = pane.child(knowledge_row(controller, index, item, i18n, theme));
    }
    pane
}

fn knowledge_row(
    controller: &Entity<PersonalizationController>,
    index: usize,
    item: &Knowledge,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Div {
    let helper_size = theme.helper_size();
    let remove_target = controller.clone();
    let item_id = item.id.trim().to_owned();
    let button_id = format!("knowledge-remove-{index}-{item_id}");
    let remove_disabled = item_id.is_empty();
    div()
        .w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .flex()
        .flex_col()
        .gap(px(4.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(ui::ui_font())
                        .text_size(theme.body_size())
                        .line_height(theme.control_line_height())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(item.name.clone()),
                )
                .child(
                    ui::Button::new(button_id, i18n.t("more.remove"))
                        .danger()
                        .size(ui::ControlSize::Small)
                        .min_width(px(72.))
                        .disabled(remove_disabled)
                        .on_click(move |_event, _window, cx| {
                            let id = item_id.clone();
                            remove_target.update(cx, |ctrl, cx| {
                                ctrl.remove_knowledge(&id, cx);
                            });
                        }),
                ),
        )
        .when(!item.usage.is_empty(), |row| {
            row.child(
                div()
                    .font(ui::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(theme.muted())
                    .child(item.usage.clone()),
            )
        })
        .when(!item.body.is_empty(), |row| {
            row.child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.body_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.ink())
                    .whitespace_normal()
                    .child(item.body.clone()),
            )
        })
}

fn memory_icon(size: Pixels) -> ui::icons::Icon {
    ui::icons::layout_grid().size(size)
}
