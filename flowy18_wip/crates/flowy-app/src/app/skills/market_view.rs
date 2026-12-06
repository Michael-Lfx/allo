//! Stateless Skills Market shelf canvas, search/category filters, and cards.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Div, Entity, Hsla, Pixels, SharedString, Window, div,
    prelude::*, px,
};
use gpui_kit::base::input::{InputAccessibility, InputEditorStyle, InputState};

use super::controller::{
    MySkillsTab, ShelfCard, SkillsController, SkillsEvent,
};
use crate::app::Section;
use crate::app::state::ActiveDialog;
use crate::i18n::I18n;

const SHELF_SUMMARY_LINES: f32 = 2.;

/// Market category filter tabs, in shelf order. Labels live in locale files.
pub(super) const MARKET_CATEGORIES: &[(&str, &str)] = &[
    ("integrations", "skills.cat_integrations"),
    ("automation", "skills.cat_automation"),
    ("research", "skills.cat_research"),
    ("development", "skills.cat_development"),
    ("productivity", "skills.cat_productivity"),
    ("communication", "skills.cat_communication"),
    ("creative", "skills.cat_creative"),
    ("knowledge", "skills.cat_knowledge"),
    ("agents", "skills.cat_agents"),
    ("operations", "skills.cat_operations"),
    ("security", "skills.cat_security"),
    ("finance", "skills.cat_finance"),
    ("lifestyle", "skills.cat_lifestyle"),
    ("other", "skills.cat_other"),
];

/// Read-only inputs and top-bar slot for the Skills Market canvas.
pub(in crate::app) struct MarketViewProps<'a> {
    pub(in crate::app) skills: &'a Entity<SkillsController>,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) top_bar: AnyElement,
}

/// Top-bar trailing controls (`My Skills` and `Create` dropdown trigger) for
/// the host's co-planar `skills-top-bar`.
pub(in crate::app) fn render_market_top_bar_actions(
    skills: &Entity<SkillsController>,
    i18n: &I18n,
    ui: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> AnyElement {
    let create_open = skills.read(cx).create_menu();
    let mine_target = skills.clone();
    let mine_label = SharedString::from(i18n.t("skills.library_search"));
    let (ink, muted) = (Hsla::from(theme.ink()), Hsla::from(theme.muted()));
    let mine_btn = theme::Button::new("skills-mine", i18n.t("skills.mine"))
        .framed()
        .size(theme::ControlSize::Small)
        .height(theme::top_bar_control_height(&theme))
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            let label = mine_label.clone();
            mine_target.update(cx, |ctrl, cx| {
                let style = InputEditorStyle {
                    foreground: ink,
                    muted_foreground: muted,
                    caret: ink,
                    ..Default::default()
                };
                let a11y = InputAccessibility::new(Some(gpui::Role::TextInput))
                    .with_label(Some(label.clone()))
                    .with_placeholder(Some(label));
                ctrl.mine_query.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                    input.set_editor_style(style);
                    input.set_accessibility(a11y);
                });
                ctrl.mine_tab = MySkillsTab::Installed;
                ctrl.mine_selected = None;
                cx.emit(SkillsEvent::OpenSection(Section::MySkills));
                cx.notify();
            });
        });

    let create_target = skills.clone();
    let create_btn = theme::SelectField::new(
        "skills-create",
        i18n.t("skills.create"),
        i18n.t("skills.create"),
    )
    .size(theme::ControlSize::Small)
    .height(theme::top_bar_control_height(&theme))
    .expanded(create_open)
    .anchor("skills-create", ui)
    .on_click(move |_event, _window, cx| {
        cx.stop_propagation();
        create_target.update(cx, |_, cx| {
            cx.emit(SkillsEvent::ToggleCreateMenu);
        });
    });

    h_flex()
        .gap(theme.space(8.))
        .child(mine_btn)
        .child(create_btn)
        .into_any_element()
}

pub(in crate::app) fn render_market_canvas(
    props: MarketViewProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    props
        .skills
        .update(cx, |ctrl, cx| ctrl.arm_follow(window, cx));
    let ctrl = props.skills.read(cx);
    let (query, scroll) = (ctrl.query.clone(), ctrl.scroll.clone());
    let active_category = ctrl.shelf.category.clone();
    let (loading, unavailable) = (ctrl.shelf.loading, ctrl.shelf.unavailable);
    let import_error = ctrl.jobs.import_error;
    let cards = ctrl.shelf.cards.clone();

    let (theme, i18n, skills) = (props.theme, props.i18n, props.skills);
    let filter_strip = v_flex()
        .w_full()
        .min_w_0()
        .gap(theme.space(12.))
        .child(skills_search_field(skills, query, i18n))
        .child(skills_filters(
            skills,
            active_category.as_deref(),
            i18n,
            theme,
        ));
    let page = theme::PageColumn::new().child(filter_strip);
    let content = if loading && cards.is_empty() {
        let spinner = div()
            .flex_1()
            .flex()
            .items_center()
            .justify_center()
            .child(skills_loading_status(i18n, theme));
        v_flex()
            .w_full()
            .min_h_full()
            .min_w_0()
            .child(page.flex_shrink_0())
            .child(spinner)
    } else {
        let grid =
            skills_grid(skills, &cards, loading, unavailable, i18n, theme);
        div()
            .w_full()
            .min_h_full()
            .min_w_0()
            .child(page.child(grid))
    };

    let scroll_target = skills.clone();
    let scroll_area = theme::scroll_area("skills-scroll", &theme)
        .track_scroll(&scroll)
        .a11y_label(i18n.t("a11y.scroll_skills_catalog"))
        .on_scroll(move |_event, window, cx| {
            scroll_target.update(cx, |ctrl, cx| {
                ctrl.on_shelf_scroll(window, cx);
            });
        })
        .flex_1()
        .min_w_0()
        .min_h_0()
        .child(content);

    v_flex()
        .flex_1()
        .min_w_0()
        .h_full()
        .child(props.top_bar)
        .children(
            import_error
                .map(|key| skills_import_error(skills, key, i18n, theme)),
        )
        .child(scroll_area)
        .into_any_element()
}

fn skills_search_field(
    skills: &Entity<SkillsController>,
    query: Entity<InputState>,
    i18n: &I18n,
) -> impl IntoElement + use<> {
    let target = skills.clone();
    div().w_full().min_w_0().max_w(px(440.)).flex().child(
        theme::SearchField::new(
            "skills-search",
            i18n.t("skills.search"),
            query,
        )
        .placeholder(i18n.t("skills.search"))
        .clear_button(
            i18n.t("library.clear_search"),
            move |_event, window, cx| {
                target.update(cx, |ctrl, cx| {
                    ctrl.query.update(cx, |i, cx| i.set_value("", window, cx));
                    ctrl.touch_query(cx);
                });
            },
        )
        .debug_selector("skills-search"),
    )
}

fn skills_import_error(
    skills: &Entity<SkillsController>,
    key: &'static str,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let target = skills.clone();
    let icon = theme::icons::circle_alert()
        .size(px(16.))
        .text_color(theme.danger());
    let close = theme::IconButton::new(
        "skills-import-error-close",
        i18n.t("ui.close"),
        theme::icons::x(),
    )
    .size(theme::ControlSize::Small)
    .on_click(move |_event, _window, cx| {
        target.update(cx, |ctrl, cx| {
            ctrl.jobs.import_error = None;
            cx.notify();
        });
    });
    theme::Notice::new("skills-import-error", i18n.t(key))
        .error()
        .bordered()
        .icon(icon)
        .trailing(close)
        .mx_4()
        .mb_2()
        .rounded(theme.radius_control())
        .bg(theme.danger_bg())
        .text_color(theme.ink())
}

fn skills_filters(
    skills: &Entity<SkillsController>,
    active_category: Option<&str>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let mut row =
        theme::FilterTabs::new("skills-tabs", i18n.t("library.categories"));
    let all_target = skills.clone();
    row = row.child(
        theme::filter_chip(
            "skill-filter-all",
            i18n.t("skills.cat_all"),
            active_category.is_none(),
            &theme,
        )
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            all_target.update(cx, |ctrl, cx| {
                ctrl.shelf.category = None;
                ctrl.refresh_shelf(cx);
            });
        }),
    );
    for (slug, key) in MARKET_CATEGORIES {
        let slug = (*slug).to_owned();
        let selected = active_category == Some(slug.as_str());
        let id = SharedString::from(format!("skill-filter-{slug}"));
        let target = skills.clone();
        row = row.child(
            theme::filter_chip(id, i18n.t(key), selected, &theme).on_click(
                move |_event, _window, cx| {
                    cx.stop_propagation();
                    let next = slug.clone();
                    target.update(cx, |ctrl, cx| {
                        ctrl.shelf.category = Some(next);
                        ctrl.refresh_shelf(cx);
                    });
                },
            ),
        );
    }
    row
}

fn skills_grid(
    skills: &Entity<SkillsController>,
    cards: &[ShelfCard],
    loading: bool,
    unavailable: bool,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let mut column = v_flex().gap_4();
    if cards.is_empty() && !loading {
        let key = if unavailable {
            "skills.unavailable"
        } else {
            "skills.empty"
        };
        return column.child(
            div()
                .text_size(theme.body_size())
                .text_color(theme.muted())
                .whitespace_normal()
                .child(i18n.t(key)),
        );
    }
    for chunk in cards.chunks(3) {
        let mut row = div().flex().gap_4().items_stretch();
        for skill in chunk {
            row = row.child(shelf_card(skills, skill, i18n, theme));
        }
        for _ in chunk.len()..3 {
            row = row.child(div().flex_1().min_w_0());
        }
        column = column.child(row);
    }
    if loading {
        column = column.child(
            div()
                .w_full()
                .flex()
                .justify_center()
                .child(skills_loading_status(i18n, theme)),
        );
    }
    column
}

fn skills_loading_status(
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    theme::loading_status("skills-loading", i18n.t("ui.loading"), &theme)
}

fn shelf_card(
    skills: &Entity<SkillsController>,
    skill: &ShelfCard,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let card = skill.clone();
    let element_id = SharedString::from(format!(
        "skill-card-{}-{}",
        skill.owner, skill.slug
    ));
    let title = skill.title.clone();
    let summary = skill.summary.replace(['\n', '\r'], " ");
    let target = skills.clone();
    let footer = div()
        .w_full()
        .max_h(shelf_tag_row_height(theme))
        .overflow_hidden()
        .child(shelf_tags(skill, i18n, theme));
    theme::ObjectCard::new(title.clone())
        .id(element_id)
        .a11y_label(title)
        .description(summary)
        .footer(footer)
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            let opened = card.clone();
            target.update(cx, |ctrl, cx| {
                ctrl.opened = Some(opened);
                cx.emit(SkillsEvent::OpenDialog(ActiveDialog::RemoteSkill));
                cx.notify();
            });
        })
        .flex_1()
        .min_w_0()
        .h(shelf_card_height(theme))
}

/// Title, two clamped summary lines, and one tag row, matching `ObjectCard`.
pub(super) fn shelf_card_height(theme: ResolvedTheme) -> Pixels {
    let title = theme.body_size() * 1.5;
    let summary = theme.helper_size() * 1.5 * SHELF_SUMMARY_LINES;
    // 12px top/bottom padding + 2px border + 2px title gap + 8px footer gap.
    px(36.) + title + summary + shelf_tag_row_height(theme)
}

pub(super) fn shelf_tag_row_height(theme: ResolvedTheme) -> Pixels {
    theme.caption_size() * 1.5 + px(4.)
}

fn shelf_tags(
    skill: &ShelfCard,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement + use<> {
    let mut row = h_flex().gap_1().flex_wrap();
    let author = if skill.official {
        i18n.t("skills.author_official")
    } else {
        skill.owner.clone()
    };
    row = row.child(skill_text_tag(theme, author));
    if skill.version != flowy_skills::UNVERSIONED {
        row = row.child(skill_text_tag(theme, skill.version.clone()));
    }
    for category in &skill.categories {
        row = row.child(skill_text_tag(
            theme,
            market_category_label(i18n, category),
        ));
    }
    row
}

pub(super) fn market_category_label(i18n: &I18n, slug: &str) -> String {
    MARKET_CATEGORIES
        .iter()
        .find(|(id, _)| *id == slug)
        .map_or_else(|| slug.to_owned(), |(_, key)| i18n.t(key))
}

pub(super) fn skill_text_tag(
    theme: ResolvedTheme,
    label: impl Into<SharedString>,
) -> Div {
    div()
        .px_2()
        .py(px(2.))
        .rounded(theme.radius_control())
        .bg(theme.soft())
        .font(theme::ui_font())
        .text_size(theme.helper_size())
        .text_color(theme.muted())
        .child(label.into())
}
