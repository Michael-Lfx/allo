//! Stateless native GPUI views for the independent Memory Management page.

use flowy_agent::memory::{
    MemoryCategory, MemoryItemSummary, MemoryStatus, SubjectKind,
};
use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Div, Entity, FontWeight, SharedString, Window, div,
    prelude::*, px,
};

use super::local_memory_controller::LocalMemoryController;
use super::local_memory_state::{
    MemoryLoadErrorKind, MemoryLoadState, MemoryPageBanner, MemoryTab,
    category_label,
};
use super::local_memory_subjects_pane::{
    render_empty_items_state, render_load_more_button,
    render_subject_split_view,
};
use crate::i18n::I18n;

const CONTENT_MAX_WIDTH: f32 = 980.0;

/// Renders the standalone Memory Management page hosted inside Personalization.
pub(super) fn render_local_memory_page(
    top_bar: AnyElement,
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
    _window: &mut Window,
    cx: &App,
) -> gpui::Stateful<Div> {
    let measure_target = controller.downgrade();
    let header = render_header_bar(controller, i18n, theme, cx);
    let controls = render_filter_controls(controller, i18n, theme, cx);
    let banners = render_status_banners(controller, i18n, theme, cx);
    let body = render_main_body(controller, i18n, ui_ctx, theme, cx);

    let stage = div()
        .id("memory-management-stage")
        .flex_1()
        .min_h_0()
        .min_w_0()
        .w_full()
        .max_w(px(CONTENT_MAX_WIDTH))
        .mx_auto()
        .px(px(24.))
        .pt(px(16.))
        .pb(px(20.))
        .flex()
        .flex_col()
        .gap(px(12.))
        .child(header)
        .child(controls)
        .child(ui::h_divider())
        .children(banners)
        .child(body);

    let measured = ui::PrepaintBounds::new(stage, move |bounds, cx| {
        let width: f32 = bounds.size.width.into();
        let _ = measure_target.update(cx, |ctrl, cx| {
            ctrl.update_measured_width(width, cx);
        });
    });

    div()
        .id("local-memory-page")
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .child(top_bar)
        .child(measured)
}

fn render_header_bar(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> gpui::Stateful<Div> {
    let ctrl = controller.read(cx);
    let header_focus = ctrl.list_header_focus.clone();
    let add_disabled = ctrl.open_error.is_some()
        || ctrl.active_scope_subject_archived()
        || matches!(ctrl.load_state, MemoryLoadState::Error(_));
    let back_target = controller.clone();
    let add_target = controller.clone();

    div()
        .id("memory-page-header")
        .track_focus(&header_focus)
        .tab_stop(true)
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .min_w_0()
                .child(
                    ui::Button::new(
                        "memory-back-button",
                        i18n.t("memory.back"),
                    )
                    .ghost()
                    .size(ui::ControlSize::Small)
                    .icon(ui::icons::arrow_left().size(px(14.)))
                    .on_click(move |_, _, cx| {
                        back_target
                            .update(cx, LocalMemoryController::request_back);
                    }),
                )
                .child(
                    ui::Title::new(
                        ui::TitleLevel::Page,
                        i18n.t("memory.title"),
                    )
                    .theme(theme),
                ),
        )
        .child(
            ui::Button::new("memory-add-button", i18n.t("memory.add_item"))
                .primary()
                .size(ui::ControlSize::Medium)
                .icon(ui::icons::plus().size(px(14.)))
                .disabled(add_disabled)
                .on_click(move |_, _, cx| {
                    add_target.update(
                        cx,
                        LocalMemoryController::open_add_item_editor,
                    );
                }),
        )
}

fn render_filter_controls(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> Div {
    let ctrl = controller.read(cx);
    let active_tab = ctrl.tab;
    let search_query = ctrl.search_query.clone();
    let show_muted = ctrl.show_muted;

    let (t_self, t_matters, t_contacts) =
        (controller.clone(), controller.clone(), controller.clone());
    let segments = ui::SegmentedControl::new("memory-view-tabs", &theme)
        .option(
            ui::SegmentedOption::new(
                "memory-tab-self",
                i18n.t("memory.tab_self"),
            )
            .selected(active_tab == MemoryTab::SelfTab)
            .on_click(move |_, _, cx| {
                t_self.update(cx, |c, cx| c.select_tab(MemoryTab::SelfTab, cx));
            }),
        )
        .option(
            ui::SegmentedOption::new(
                "memory-tab-matters",
                i18n.t("memory.tab_matters"),
            )
            .selected(active_tab == MemoryTab::Matters)
            .on_click(move |_, _, cx| {
                t_matters
                    .update(cx, |c, cx| c.select_tab(MemoryTab::Matters, cx));
            }),
        )
        .option(
            ui::SegmentedOption::new(
                "memory-tab-contacts",
                i18n.t("memory.tab_contacts"),
            )
            .selected(active_tab == MemoryTab::Contacts)
            .on_click(move |_, _, cx| {
                t_contacts
                    .update(cx, |c, cx| c.select_tab(MemoryTab::Contacts, cx));
            }),
        );

    let clear_target = controller.clone();
    let search = ui::SearchField::new(
        "memory-search-input",
        i18n.t("memory.search_placeholder"),
        search_query,
    )
    .size(ui::ControlSize::Small)
    .placeholder(i18n.t("memory.search_placeholder"))
    .clear_button(i18n.t("library.clear_search"), move |_, _, cx| {
        clear_target.update(cx, LocalMemoryController::clear_filters);
    });

    let muted_target = controller.clone();
    let muted_label = i18n.t("memory.show_muted");
    let muted_toggle = div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            ui::Switch::new(
                "memory-toggle-muted",
                muted_label.clone(),
                show_muted,
            )
            .theme(theme)
            .on_change(move |checked, _, cx| {
                let value = *checked;
                muted_target.update(cx, |c, cx| c.set_show_muted(value, cx));
            }),
        )
        .child(
            div()
                .font(ui::ui_font())
                .text_size(theme.helper_size())
                .line_height(
                    theme.control_line_height_for(ui::ControlSize::Small),
                )
                .text_color(theme.muted())
                .whitespace_nowrap()
                .child(muted_label),
        );

    div()
        .w_full()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(segments)
        .child(
            div()
                .flex_1()
                .min_w(px(200.))
                .max_w(px(360.))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().flex_1().min_w(px(140.)).child(search))
                .child(muted_toggle),
        )
}

fn render_status_banners(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> Vec<AnyElement> {
    let ctrl = controller.read(cx);
    let mut banners = Vec::new();
    if ctrl.cleanup_pending {
        let retry_target = controller.clone();
        let retrying = ctrl.cleanup_retrying;
        banners.push(
            ui::Notice::new(
                "memory-cleanup-pending-notice",
                i18n.t("memory.cleanup_pending"),
            )
            .bordered()
            .aria_label(i18n.t("memory.cleanup_pending"))
            .debug_selector("memory-cleanup-pending-notice")
            .icon(
                ui::icons::clock()
                    .size(px(14.))
                    .text_color(theme.status_attention()),
            )
            .trailing(
                ui::Button::new(
                    "memory-retry-cleanup",
                    i18n.t("memory.retry_cleanup"),
                )
                .secondary()
                .size(ui::ControlSize::Small)
                .loading(retrying)
                .on_click(move |_, _, cx| {
                    retry_target
                        .update(cx, LocalMemoryController::retry_cleanup);
                }),
            )
            .into_any_element(),
        );
    }
    if let Some(banner) = &ctrl.page_banner {
        let dismiss_target = controller.clone();
        let (message, is_error) = match banner {
            MemoryPageBanner::SubjectConflict { current_rev } => {
                let rev = current_rev.to_string();
                (
                    i18n.tf("memory.subject_conflict", &[("current", &rev)]),
                    true,
                )
            }
            MemoryPageBanner::NotFoundRefreshed => {
                (i18n.t("memory.error_not_found_refresh"), false)
            }
            MemoryPageBanner::CleanupCompleted => {
                (i18n.t("memory.cleanup_completed"), false)
            }
            MemoryPageBanner::Error(key) => (i18n.t(key), true),
        };
        let mut notice = ui::Notice::new("memory-page-banner", message.clone())
            .bordered()
            .aria_label(message)
            .trailing(
                ui::IconButton::new(
                    "memory-dismiss-banner",
                    i18n.t("memory.dismiss_banner"),
                    ui::icons::x().size(px(12.)),
                )
                .size(ui::ControlSize::Small)
                .on_click(move |_, _, cx| {
                    dismiss_target
                        .update(cx, LocalMemoryController::dismiss_page_banner);
                }),
            );
        if is_error {
            notice = notice.error();
        }
        banners.push(notice.into_any_element());
    }
    banners
}

fn render_main_body(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    ui_ctx: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> AnyElement {
    let ctrl = controller.read(cx);
    if ctrl.opening {
        return div()
            .id("memory-opening-state")
            .flex_1()
            .min_h_0()
            .w_full()
            .py(px(24.))
            .flex()
            .justify_center()
            .child(ui::loading_status(
                "memory-opening-status",
                i18n.t("memory.loading"),
                &theme,
            ))
            .into_any_element();
    }
    if let Some(err_kind) = ctrl.open_error {
        return render_error_retry_state(controller, err_kind, i18n, theme)
            .into_any_element();
    }
    if let MemoryLoadState::Error(err_kind) = ctrl.load_state {
        return render_error_retry_state(controller, err_kind, i18n, theme)
            .into_any_element();
    }
    match ctrl.tab {
        MemoryTab::SelfTab => {
            render_self_view(controller, i18n, theme, cx).into_any_element()
        }
        MemoryTab::Matters => render_subject_split_view(
            controller,
            SubjectKind::Matter,
            i18n,
            ui_ctx,
            theme,
            cx,
        )
        .into_any_element(),
        MemoryTab::Contacts => render_subject_split_view(
            controller,
            SubjectKind::Contact,
            i18n,
            ui_ctx,
            theme,
            cx,
        )
        .into_any_element(),
    }
}

fn render_error_retry_state(
    controller: &Entity<LocalMemoryController>,
    kind: MemoryLoadErrorKind,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Stateful<Div> {
    let retry_target = controller.clone();
    div()
        .id("memory-load-error-state")
        .flex_1()
        .min_h_0()
        .w_full()
        .pt(px(12.))
        .child(
            ui::Notice::new(
                "memory-load-error-notice",
                i18n.t(kind.message_key()),
            )
            .error()
            .bordered()
            .title(i18n.t("memory.load_error_title"))
            .aria_label(i18n.t("memory.load_error_title"))
            .debug_selector("memory-load-error-notice")
            .icon(
                ui::icons::circle_alert()
                    .size(px(16.))
                    .text_color(theme.danger()),
            )
            .trailing(
                ui::Button::new("memory-retry-load", i18n.t("memory.retry"))
                    .secondary()
                    .size(ui::ControlSize::Small)
                    .on_click(move |_, _, cx| {
                        retry_target
                            .update(cx, LocalMemoryController::retry_load);
                    }),
            ),
        )
}

fn render_self_view(
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    cx: &App,
) -> gpui::Stateful<Div> {
    let ctrl = controller.read(cx);
    let hint = ui::Notice::new(
        "memory-self-boundary-hint",
        i18n.t("memory.self_boundary_hint"),
    )
    .bordered()
    .aria_label(i18n.t("memory.self_boundary_hint"))
    .icon(ui::icons::info().size(px(14.)).text_color(theme.muted()));

    let mut content = div().w_full().flex().flex_col().gap(px(14.)).child(hint);
    match ctrl.load_state {
        MemoryLoadState::Idle | MemoryLoadState::Loading => {
            content =
                content.child(div().py(px(24.)).flex().justify_center().child(
                    ui::loading_status(
                        "memory-self-loading",
                        i18n.t("memory.loading"),
                        &theme,
                    ),
                ));
        }
        MemoryLoadState::Ready => {
            if ctrl.items.is_empty() {
                content = content.child(render_empty_items_state(
                    controller,
                    !ctrl.search_text.trim().is_empty(),
                    false,
                    i18n,
                    theme,
                ));
            } else {
                let redlines: Vec<&MemoryItemSummary> = ctrl
                    .items
                    .iter()
                    .filter(|item| item.category == MemoryCategory::Redline)
                    .collect();
                let preferences: Vec<&MemoryItemSummary> = ctrl
                    .items
                    .iter()
                    .filter(|item| item.category == MemoryCategory::Preference)
                    .collect();
                let others: Vec<&MemoryItemSummary> = ctrl
                    .items
                    .iter()
                    .filter(|item| {
                        matches!(
                            item.category,
                            MemoryCategory::Fact | MemoryCategory::Note
                        )
                    })
                    .collect();
                for (section_id, heading_key, group_items) in [
                    (
                        "memory-group-redlines",
                        "memory.group_redlines",
                        redlines,
                    ),
                    (
                        "memory-group-preferences",
                        "memory.group_preferences",
                        preferences,
                    ),
                    ("memory-group-other", "memory.group_other", others),
                ] {
                    if group_items.is_empty() {
                        continue;
                    }
                    content = content.child(render_item_group(
                        section_id,
                        i18n.t(heading_key),
                        &group_items,
                        false,
                        controller,
                        i18n,
                        theme,
                    ));
                }
                if ctrl.has_more {
                    content = content.child(render_load_more_button(
                        controller,
                        ctrl.loading_more,
                        i18n,
                    ));
                }
            }
        }
        MemoryLoadState::Error(_) => {}
    }

    div()
        .id("memory-self-view")
        .flex_1()
        .min_h_0()
        .w_full()
        .flex()
        .flex_col()
        .child(
            ui::scroll_area("memory-self-scroll", &theme)
                .a11y_label(i18n.t("a11y.scroll_memory_main"))
                .flex_1()
                .min_h_0()
                .viewport_style(|s| s.pb(px(16.)).flex().flex_col())
                .child(content),
        )
}

fn render_item_group(
    id: &'static str,
    heading: String,
    items: &[&MemoryItemSummary],
    show_contact_owner: bool,
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> gpui::Stateful<Div> {
    let mut group = div().id(id).w_full().flex().flex_col().gap(px(8.)).child(
        div()
            .id(SharedString::from(format!("{id}-heading")))
            .role(gpui::Role::Heading)
            .aria_label(heading.clone())
            .font(ui::ui_font())
            .text_size(theme.section_title_size())
            .line_height(theme.control_line_height())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.ink())
            .child(heading),
    );
    for item in items {
        group = group.child(render_item_card(
            item,
            show_contact_owner,
            controller,
            i18n,
            theme,
        ));
    }
    #[cfg(test)]
    let group = group.debug_selector(move || id.to_owned());
    group
}

pub(super) fn render_item_card(
    item: &MemoryItemSummary,
    show_contact_owner: bool,
    controller: &Entity<LocalMemoryController>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> ui::InteractiveDiv {
    let card_id = SharedString::from(format!("memory-item-row-{}", item.id));
    let item_id = item.id.clone();
    let target = controller.clone();
    let cat_text = category_label(item.category, i18n);
    let cat_pill = match item.category {
        MemoryCategory::Redline => ui::StatusPill::new(cat_text).danger(),
        MemoryCategory::Preference => ui::StatusPill::new(cat_text).active(),
        MemoryCategory::Fact | MemoryCategory::Note => {
            ui::StatusPill::new(cat_text)
        }
    }
    .compact()
    .theme(theme);

    let preview = if item.body_truncated {
        format!("{}…", item.body_preview)
    } else {
        item.body_preview.clone()
    };
    let hover_border = theme.control_border_hover();
    let hover_bg = theme.soft();

    ui::interactive(card_id, item.title.clone(), &theme)
        .w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .hover(move |s| s.border_color(hover_border).bg(hover_bg))
        .flex()
        .flex_col()
        .gap(px(6.))
        .on_click(move |_, _, cx| {
            let id = item_id.clone();
            target.update(cx, |c, cx| c.open_detail(id, cx));
        })
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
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
                        .whitespace_nowrap()
                        .truncate()
                        .child(item.title.clone()),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .when(item.status == MemoryStatus::Muted, |row| {
                            row.child(
                                ui::StatusPill::new(
                                    i18n.t("memory.paused_badge"),
                                )
                                .warning()
                                .compact()
                                .theme(theme),
                            )
                        })
                        .child(cat_pill),
                ),
        )
        .when(
            show_contact_owner && item.subject_kind == SubjectKind::Contact,
            |card| {
                card.child(
                    div()
                        .font(ui::ui_font())
                        .text_size(theme.helper_size())
                        .line_height(theme.helper_size() * 1.4)
                        .text_color(theme.muted())
                        .child(i18n.tf(
                            "memory.item_owner_contact",
                            &[("name", &item.subject_name)],
                        )),
                )
            },
        )
        .child(
            div()
                .w_full()
                .flex()
                .items_end()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(ui::ui_font())
                        .text_size(theme.body_size())
                        .line_height(theme.multiline_line_height())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(preview),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(2.))
                        .font(ui::ui_font())
                        .text_size(theme.helper_size())
                        .line_height(theme.helper_size() * 1.4)
                        .text_color(theme.muted())
                        .child(i18n.t("memory.view_detail"))
                        .child(ui::icons::chevron_right().size(px(12.))),
                ),
        )
}
