//! Stateless native GPUI renderer for the searchable 「选择记忆」 popover
//! grouped into 「当前事项」 and 「全局」 using `DialogueScope` candidates only.

use std::collections::HashSet;

use flowy_composer::SubmitComposer;
use flowy_i18n::I18n;
use flowy_memory::{MAX_DIALOGUE_PREVIEW_ITEMS, MemoryItemSummary};
use flowy_ui as ui;
use flowy_ui::ResolvedTheme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, App, Entity, FontWeight, div, prelude::*, px};

use super::controller::DialogueMemoryController;
use super::state::LoadPhase;

const PICKER_WIDTH_PX: f32 = 368.0;

pub(super) fn render_memory_picker_popover(
    controller: &Entity<DialogueMemoryController>,
    selected_ids: &HashSet<String>,
    max_height_px: f32,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    let open_failed = ctrl.is_open_failed();
    let phase = ctrl.picker_phase();
    let search_state = ctrl.search_query().clone();
    let search_text = ctrl.search_text().to_owned();
    let verified_matter_name = ctrl.verified_matter().map(|m| {
        super::matter_selector_view::disambiguated_matter_name(
            m,
            ctrl.active_matters(),
        )
    });
    let matter_items: Vec<MemoryItemSummary> =
        ctrl.picker_matter_items().to_vec();
    let global_items: Vec<MemoryItemSummary> =
        ctrl.picker_global_items().to_vec();
    let notice_key = ctrl.preview_notice();
    let selected_count = selected_ids.len();
    let mut effective_selected = ctrl.pending_selection_ids();
    effective_selected.extend(selected_ids.iter().cloned());

    let count_str = selected_count.to_string();
    let max_str = MAX_DIALOGUE_PREVIEW_ITEMS.to_string();
    let count_label = i18n.tf(
        "memory.preview_count",
        &[("count", count_str.as_str()), ("max", max_str.as_str())],
    );

    let header = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.helper_size())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.ink())
                        .child(i18n.t("memory.pick_button")),
                )
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .child(count_label),
                ),
        )
        .child({
            let target = controller.clone();
            let label = i18n.t("memory.manage_entry");
            ui::interactive("memory-picker-manage", label.clone(), &theme)
                .tab_index(1)
                .h(px(24.))
                .px(px(6.))
                .rounded(theme.radius_control())
                .flex()
                .items_center()
                .font(ui::ui_font())
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .cursor_pointer()
                .hover(move |s| s.bg(theme.hover_bg()).text_color(theme.ink()))
                .child(label)
                .on_click(move |_, _, cx| {
                    target.update(
                        cx,
                        DialogueMemoryController::request_open_management,
                    );
                })
        });

    let local_only_bar = div()
        .w_full()
        .min_w_0()
        .px(px(8.))
        .py(px(5.))
        .rounded(theme.radius_control())
        .bg(theme.soft().opacity(0.7))
        .flex()
        .items_center()
        .gap(px(6.))
        .child(
            ui::icons::eye_off()
                .size(px(12.))
                .flex_none()
                .text_color(theme.muted()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .font(ui::ui_font())
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(i18n.t("memory.preview_local_only")),
        );

    let clear_target = controller.clone();
    let search_wrap = div()
        .w_full()
        .min_w_0()
        .on_action(|_: &SubmitComposer, _, cx| {
            cx.stop_propagation();
        })
        .child(
            ui::SearchField::new(
                "composer-memory-search",
                i18n.t("memory.search_placeholder"),
                search_state,
            )
            .size(ui::ControlSize::Small)
            .placeholder(i18n.t("memory.search_placeholder"))
            .clear_button(
                i18n.t("library.clear_search"),
                move |_, _, cx| {
                    clear_target
                        .update(cx, DialogueMemoryController::clear_search);
                },
            ),
        );

    let list_budget = (max_height_px - 150.0).max(120.0);
    let mut panel = div()
        .id("composer-memory-picker-panel")
        .debug_selector(|| "composer-memory-picker-panel".to_owned())
        .tab_group()
        .w(px(PICKER_WIDTH_PX))
        .shadow_md()
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.control_border())
        .bg(theme.card())
        .p(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(header)
        .child(local_only_bar)
        .child(search_wrap);

    if open_failed {
        panel = panel.child(
            ui::Notice::new(
                "memory-picker-unavailable",
                i18n.t("memory.service_unavailable"),
            )
            .error()
            .bordered()
            .aria_label(i18n.t("memory.service_unavailable")),
        );
        return panel.into_any_element();
    }

    if let Some(key) = notice_key {
        let msg = i18n.t(key);
        panel = panel.child(
            ui::Notice::new("memory-picker-notice", msg.clone())
                .bordered()
                .aria_label(msg),
        );
    }

    let has_any = !matter_items.is_empty() || !global_items.is_empty();
    let content = match phase {
        LoadPhase::Loading if !has_any => div()
            .py(px(18.))
            .flex()
            .justify_center()
            .child(ui::loading_status(
                "memory-picker-loading",
                i18n.t("memory.loading"),
                &theme,
            ))
            .into_any_element(),
        LoadPhase::Error(key) => {
            ui::Notice::new("memory-picker-load-err", i18n.t(key))
                .error()
                .bordered()
                .aria_label(i18n.t(key))
                .into_any_element()
        }
        _ if !has_any => {
            let trimmed = search_text.trim();
            let mut empty = div()
                .py(px(16.))
                .px(px(8.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(if trimmed.is_empty() {
                            if verified_matter_name.is_none() {
                                i18n.t("memory.picker_empty_global_only")
                            } else {
                                i18n.t("memory.picker_empty")
                            }
                        } else {
                            i18n.t("memory.picker_no_matches")
                        }),
                );
            if !trimmed.is_empty() {
                let target = controller.clone();
                empty = empty.child(
                    ui::Button::new(
                        "memory-picker-clear-search",
                        i18n.t("library.clear_search"),
                    )
                    .variant(ui::ControlVariant::Secondary)
                    .size(ui::ControlSize::Small)
                    .on_click(move |_, _, cx| {
                        target
                            .update(cx, DialogueMemoryController::clear_search);
                    }),
                );
            }
            empty.into_any_element()
        }
        _ => {
            let mut scroll =
                ui::scroll_area("composer-memory-picker-scroll", &theme)
                    .a11y_label(i18n.t("a11y.scroll_composer_memory_picker"))
                    .debug_selector(|| {
                        "composer-memory-picker-scroll".to_owned()
                    })
                    .max_h_viewport(px(list_budget))
                    .contain_scroll()
                    .viewport_style(|vp| vp.flex().flex_col().gap(px(8.)));

            if let Some(matter_name) = verified_matter_name {
                let heading = format!(
                    "{} · {matter_name}",
                    i18n.t("memory.group_current_matter")
                );
                scroll = scroll.child(render_candidate_group(
                    controller,
                    heading,
                    &matter_items,
                    true,
                    &effective_selected,
                    selected_count,
                    i18n,
                    theme,
                ));
            } else {
                scroll = scroll.child(
                    div()
                        .px(px(6.))
                        .font(ui::ui_font())
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .child(i18n.t("memory.picker_unbound_hint")),
                );
            }

            if !global_items.is_empty() {
                scroll = scroll.child(render_candidate_group(
                    controller,
                    i18n.t("memory.group_global"),
                    &global_items,
                    false,
                    &effective_selected,
                    selected_count,
                    i18n,
                    theme,
                ));
            }
            scroll.into_any_element()
        }
    };

    panel.child(content).into_any_element()
}

#[expect(
    clippy::too_many_arguments,
    reason = "stateless group renderer receives explicit borrowed slice, selection set, and theme"
)]
fn render_candidate_group(
    controller: &Entity<DialogueMemoryController>,
    heading: String,
    items: &[MemoryItemSummary],
    is_matter_group: bool,
    selected_ids: &HashSet<String>,
    selected_count: usize,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Div {
    let mut group = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(3.))
        .child(
            div()
                .px(px(6.))
                .font(ui::ui_font())
                .text_size(theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted())
                .child(heading),
        );
    if items.is_empty() {
        return group.child(
            div()
                .px(px(6.))
                .py(px(4.))
                .font(ui::ui_font())
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .child(i18n.t("memory.picker_group_empty")),
        );
    }
    let scope_label = if is_matter_group {
        i18n.t("memory.group_current_matter")
    } else {
        i18n.t("memory.group_global")
    };
    let selected_badge = i18n.t("memory.picker_selected_badge");
    for item in items {
        let already_selected = selected_ids.contains(&item.id);
        let title = if item.title.is_empty() {
            i18n.t("memory.untitled_item")
        } else {
            item.title.clone()
        };
        let target = controller.clone();
        let item_id = item.id.clone();
        let row_rev = item.row_rev;
        let row_scope_label = scope_label.clone();
        let row_id = gpui::SharedString::from(format!("mem-pick-{}", item.id));
        group = group.child(
            ui::interactive(row_id, title.clone(), &theme)
                .debug_selector({
                    let id = item.id.clone();
                    move || format!("memory-picker-row-{id}")
                })
                .w_full()
                .min_w_0()
                .px(px(8.))
                .py(px(6.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(if already_selected {
                    theme.selected_ink().opacity(0.45)
                } else {
                    theme.card()
                })
                .bg(if already_selected {
                    theme.selected_bg()
                } else {
                    theme.card()
                })
                .cursor_pointer()
                .when(!already_selected, |row| {
                    row.hover(move |s| s.bg(theme.hover_bg()))
                })
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font(ui::ui_font())
                                .text_size(theme.helper_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink())
                                .child(title),
                        )
                        .when(already_selected, |el| {
                            el.child(
                                div()
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.status_active())
                                    .child(ui::icons::check().size(px(11.)))
                                    .child(selected_badge.clone()),
                            )
                        }),
                )
                .when(!item.body_preview.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(ui::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(item.body_preview.clone()),
                    )
                })
                .on_click(move |_, _, cx| {
                    target.update(cx, |c, cx| {
                        c.select_candidate(
                            item_id.clone(),
                            row_rev,
                            row_scope_label.clone(),
                            is_matter_group,
                            already_selected,
                            selected_count,
                            cx,
                        );
                    });
                }),
        );
    }
    group
}
