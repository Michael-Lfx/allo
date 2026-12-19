//! Stateless Quick Search modal presentation layer.
//!
//! Renders the scope tabs, highlighted scrollable results list, quiet search
//! input header, and keyboard footer inside `flowy_ui::ModalShell` without
//! referencing host state directly.

use std::rc::Rc;

use flowy_ui as ui;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Entity, Font, FontWeight, Hsla, IntoElement, Rgba,
    ScrollHandle, StyledText, TextRun, div, prelude::*, px,
};
use gpui_kit::base::input::InputState;

use super::engine::{
    QuickSearchRow, SearchScope, SearchTarget, highlight_byte_ranges_tokens,
    tokenize_query,
};
use super::{QuickSearchAction, QuickSearchActionHandler};
use crate::i18n::I18n;

/// Read-only inputs required to render the Quick Search modal layer.
pub(in crate::app) struct QuickSearchModalProps<'a> {
    pub(in crate::app) query: Entity<InputState>,
    pub(in crate::app) scope: SearchScope,
    pub(in crate::app) selected: usize,
    pub(in crate::app) scroll: &'a ScrollHandle,
    pub(in crate::app) rows: &'a [QuickSearchRow],
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) on_action: QuickSearchActionHandler,
}

/// Renders the Quick Search modal overlay using `flowy_ui::ModalShell`.
pub(in crate::app) fn render_quick_search_layer(
    props: QuickSearchModalProps<'_>,
    cx: &App,
) -> AnyElement {
    let theme = props.theme;
    let i18n = props.i18n;
    let query_tokens = tokenize_query(props.query.read(cx).value().trim());
    let selected = if props.rows.is_empty() {
        0
    } else {
        props.selected.min(props.rows.len() - 1)
    };
    let scope_bar =
        render_scope_bar(props.scope, theme, i18n, &props.on_action);
    let list = render_results_list(
        props.rows,
        selected,
        &query_tokens,
        props.scroll,
        theme,
        i18n,
        &props.on_action,
    );

    let on_confirm = Rc::clone(&props.on_action);
    let search_field = ui::SearchField::new(
        "quick-search-input",
        i18n.t("titlebar.search"),
        props.query,
    )
    .placeholder(i18n.t("search.placeholder"))
    .quiet()
    .on_action(move |_: &flowy_studio::SubmitComposer, window, cx| {
        on_confirm(QuickSearchAction::Confirm, window, cx);
    });

    let esc_hint = div()
        .px(px(6.))
        .py(px(2.))
        .rounded(theme.radius_control())
        .bg(theme.soft())
        .border_1()
        .border_color(theme.hairline())
        .font(ui::ui_font())
        .text_size(theme.helper_size())
        .text_color(theme.muted())
        .child("Esc");

    let body = v_flex()
        .w_full()
        .flex_1()
        .min_h_0()
        .child(scope_bar)
        .child(ui::h_divider())
        .child(list);

    ui::ModalShell::new("quick-search-card", i18n.t("titlebar.search"))
        .layer_id("quick-search-layer")
        .size(ui::ModalSize::Medium)
        .debug_selector("quick-search-card")
        .header(search_field)
        .header_actions(esc_hint)
        .scrollable(false)
        .body(body)
        .footer_leading(
            div()
                .font(ui::ui_font())
                .text_size(theme.helper_size())
                .text_color(theme.muted())
                .child(i18n.t("search.footer_hint")),
        )
        .footer(
            div()
                .font(ui::ui_font())
                .text_size(theme.helper_size())
                .text_color(theme.muted())
                .child("Ctrl+K"),
        )
        .render(&theme, props.ui, cx)
}

fn render_scope_bar(
    active_scope: SearchScope,
    theme: ResolvedTheme,
    i18n: &I18n,
    on_action: &QuickSearchActionHandler,
) -> impl IntoElement + use<> {
    let mut scope_bar = h_flex().w_full().pb(px(10.)).flex_wrap().gap(px(6.));
    for (idx, scope) in SearchScope::ALL.into_iter().enumerate() {
        let active = active_scope == scope;
        let label = i18n.t(scope.label_key());
        let hover_bg = theme.tab_selected_bg();
        let hover_ink = theme.ink();
        let on_scope = Rc::clone(on_action);
        scope_bar = scope_bar.child(
            ui::interactive(
                ("quick-search-scope", idx as u64),
                label.clone(),
                &theme,
            )
            .px(px(10.))
            .py(px(4.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(if active {
                theme.control_border()
            } else {
                theme.hairline()
            })
            .cursor_pointer()
            .font(ui::ui_font())
            .text_size(theme.helper_size())
            .font_weight(if active {
                FontWeight::MEDIUM
            } else {
                FontWeight::NORMAL
            })
            .bg(if active {
                theme.tab_selected_bg()
            } else {
                theme.card()
            })
            .text_color(if active {
                theme.tab_selected()
            } else {
                theme.tab_idle()
            })
            .hover(move |s| {
                if active {
                    s
                } else {
                    s.bg(hover_bg).text_color(hover_ink)
                }
            })
            .on_click(move |_event, window, cx| {
                on_scope(QuickSearchAction::SetScope(scope), window, cx);
            })
            .child(label),
        );
    }
    scope_bar
}

fn render_results_list(
    rows: &[QuickSearchRow],
    selected: usize,
    query_tokens: &[Vec<char>],
    scroll: &ScrollHandle,
    theme: ResolvedTheme,
    i18n: &I18n,
    on_action: &QuickSearchActionHandler,
) -> impl IntoElement + use<> {
    let sub_font = ui::ui_font_for_locale(i18n.locale().code());
    let mut title_font = sub_font.clone();
    title_font.weight = FontWeight::MEDIUM;
    let accent = theme.status_active();
    let accent_bg = theme.status_active_bg();

    let mut list = ui::scroll_area("quick-search-list", &theme)
        .track_scroll(scroll)
        .flex_shrink_1()
        .min_h_0()
        .max_h_viewport(px(360.))
        .a11y_label(i18n.t("a11y.scroll_quick_search"))
        .viewport_style(|v| {
            v.flex().flex_col().gap(px(2.)).pt(px(8.)).pb(px(4.))
        });
    #[cfg(test)]
    {
        list = list.debug_selector(|| "quick-search-list".to_owned());
    }

    if rows.is_empty() {
        return list.child(
            h_flex()
                .py_8()
                .justify_center()
                .font(ui::ui_font())
                .text_size(theme.body_size())
                .text_color(theme.muted())
                .child(i18n.t("search.empty")),
        );
    }

    let mut last_section: Option<&'static str> = None;
    for (idx, row) in rows.iter().enumerate() {
        if last_section != Some(row.section_key) {
            last_section = Some(row.section_key);
            list = list.child(
                div()
                    .px_2()
                    .pt(if idx == 0 { px(2.) } else { px(8.) })
                    .pb(px(3.))
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .child(i18n.t(row.section_key)),
            );
        }
        let is_selected = idx == selected;
        let target = row.target.clone();
        let icon = search_row_icon(&row.target, theme);
        let title = row.title.clone();
        let label = row.a11y_label.clone();
        let title_node = highlighted_text(
            title,
            query_tokens,
            title_font.clone(),
            theme.ink(),
            accent,
            accent_bg,
        );
        let subtitle_node = row.subtitle.as_ref().map(|sub| {
            highlighted_text(
                sub.clone(),
                query_tokens,
                sub_font.clone(),
                theme.muted(),
                accent,
                accent_bg,
            )
        });
        let badge = row.badge.clone();
        let hover_bg = if is_selected {
            theme.dock_selected()
        } else {
            theme.dock_hover()
        };
        let on_activate = Rc::clone(on_action);
        list = list.child(
            ui::interactive(("quick-search-row", idx as u64), label, &theme)
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(theme.radius_control())
                .cursor_pointer()
                .bg(if is_selected {
                    theme.dock_selected()
                } else {
                    theme.card()
                })
                .hover(move |el| el.bg(hover_bg))
                .h_flex()
                .gap(px(10.))
                .on_click(move |_event, window, cx| {
                    on_activate(
                        QuickSearchAction::Activate(target.clone()),
                        window,
                        cx,
                    );
                })
                .child(icon)
                .child(
                    v_flex()
                        .flex_fill()
                        .gap(px(2.))
                        .child(
                            h_flex()
                                .w_full()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_fill()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .font(ui::ui_font())
                                        .text_size(theme.body_size())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.ink())
                                        .child(title_node),
                                )
                                .when_some(badge, |line, label| {
                                    line.child(
                                        div()
                                            .flex_none()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(theme.radius_control())
                                            .bg(theme.soft())
                                            .font(ui::ui_font())
                                            .text_size(theme.helper_size())
                                            .text_color(theme.muted())
                                            .child(label),
                                    )
                                }),
                        )
                        .when_some(subtitle_node, |col, sub| {
                            col.child(
                                div()
                                    .w_full()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .font(ui::ui_font())
                                    .text_size(theme.helper_size())
                                    .text_color(theme.muted())
                                    .child(sub),
                            )
                        }),
                ),
        );
    }
    list
}

fn highlighted_text(
    text: String,
    tokens: &[Vec<char>],
    base_font: Font,
    base_color: Rgba,
    accent: Rgba,
    accent_bg: Rgba,
) -> AnyElement {
    let ranges = highlight_byte_ranges_tokens(&text, tokens);
    if ranges.is_empty() {
        return text.into_any_element();
    }
    let mut match_font = base_font.clone();
    match_font.weight = FontWeight::SEMIBOLD;
    let base_hsla = Hsla::from(base_color);
    let accent_hsla = Hsla::from(accent);
    let bg_hsla = Hsla::from(accent_bg);

    let mut runs = Vec::with_capacity(ranges.len() * 2 + 1);
    let mut cursor = 0_usize;
    for range in ranges {
        if range.start > cursor {
            runs.push(TextRun {
                len: range.start - cursor,
                font: base_font.clone(),
                color: base_hsla,
                ..Default::default()
            });
        }
        if range.end > range.start {
            runs.push(TextRun {
                len: range.end - range.start,
                font: match_font.clone(),
                color: accent_hsla,
                background_color: Some(bg_hsla),
                ..Default::default()
            });
        }
        cursor = range.end;
    }
    if cursor < text.len() {
        runs.push(TextRun {
            len: text.len() - cursor,
            font: base_font,
            color: base_hsla,
            ..Default::default()
        });
    }
    StyledText::new(text).with_runs(runs).into_any_element()
}

fn search_row_icon(target: &SearchTarget, theme: ResolvedTheme) -> AnyElement {
    let icon = match target {
        SearchTarget::Work { .. } => ui::icons::workflow(),
        SearchTarget::Message { .. } => ui::icons::message_square(),
        SearchTarget::Session(_) => ui::icons::list_check(),
        SearchTarget::Artifact(_) => ui::icons::file_text(),
        SearchTarget::Skill => ui::icons::sparkles(),
        SearchTarget::FoldSection => ui::icons::archive(),
        SearchTarget::NavigateBoard => ui::icons::layout_grid(),
        SearchTarget::NavigateLibrary => ui::icons::library(),
    };
    icon.size(px(15.))
        .text_color(theme.muted())
        .into_any_element()
}
