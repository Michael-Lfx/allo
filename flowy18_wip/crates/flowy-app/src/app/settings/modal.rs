//! Stateless Settings modal shell, navigation rail, General & Data pages,
//! and Language dropdown menu.

use std::path::PathBuf;

use flowy_studio::CreditsViewState;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Entity, FontWeight, Pixels, SharedString, div, prelude::*,
    px,
};
use gpui_kit::base::input::InputState;

use super::account::{AccountBodyProps, render_account_body};
use super::appearance_view::{AppearanceBodyProps, render_appearance_body};
use super::controller::{
    Page, Picker, PrefToggle, SettingsController, SettingsEvent,
};
use super::local_engine_view::{LocalEngineFields, render_local_engine_body};
use crate::app::Section;
use crate::app::runtime::local_engine::dev_surface_enabled;
use crate::i18n::{I18n, Locale};
use crate::prefs::{Plan, Preferences};
use crate::session::Session;

const TOP: &[Page] = &[Page::Account];
const GROUPS: &[(&str, &[Page])] = &[
    (
        "settings.group_settings",
        &[Page::General, Page::Appearance],
    ),
    ("settings.group_data", &[Page::Data]),
];
/// Shown only when [`dev_surface_enabled`].
const DEV_GROUP: (&str, &[Page]) = ("settings.group_dev", &[Page::LocalEngine]);
const BOTTOM: &[Page] = &[Page::About];

/// Inputs required to render the Settings split modal without coupling to
/// host state or OTA internals (`about_body` is injected as a slot).
pub(in crate::app) struct SettingsLayerProps<'a> {
    pub(in crate::app) settings: &'a Entity<SettingsController>,
    pub(in crate::app) session: Option<&'a Session>,
    pub(in crate::app) plan: Plan,
    pub(in crate::app) credits: &'a CreditsViewState,
    pub(in crate::app) prefs: &'a Preferences,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) about_body: AnyElement,
    pub(in crate::app) environment: Option<AnyElement>,
}

pub(in crate::app) fn render_settings_layer(
    props: SettingsLayerProps<'_>,
    cx: &App,
) -> AnyElement {
    let ctrl = props.settings.read(cx);
    let (page, picker) = (ctrl.page(), ctrl.picker());
    let query_entity = ctrl.query().clone();
    let font_size_field = ctrl.font_size_field().clone();
    let local_engine_fields = ctrl.local_engine_fields().clone();
    let store_root = ctrl.store_root().to_path_buf();
    let query = query_entity.read(cx).value().trim().to_string();

    let close_target = props.settings.clone();
    let rail_header = settings_rail_header(&props, query_entity);
    let rail_nav = settings_links(&props, page, &query);
    let body_scroll_a11y = match page {
        Page::Appearance => Some(props.i18n.t("a11y.scroll_appearance")),
        Page::Account => Some(props.i18n.t("a11y.scroll_settings_account")),
        Page::General | Page::Data | Page::LocalEngine | Page::About => None,
    };
    let (theme, ui, i18n) = (props.theme, props.ui, props.i18n);
    let fields = BodyFields {
        font_size: font_size_field,
        local_engine: local_engine_fields,
    };
    let body = settings_body(props, page, picker, fields, store_root);

    let mut shell = theme::SplitModalShell::new(
        "settings-panel",
        i18n.t("settings.general"),
    )
    .layer_id("settings-layer")
    .size(theme::ModalSize::Large)
    .rail_header(rail_header)
    .rail_nav(rail_nav)
    .rail_scroll_a11y_label(i18n.t("a11y.scroll_settings_nav"))
    .title(i18n.t(page.key()))
    .close_button(i18n.t("ui.close"), move |_e, _w, cx| {
        close_target.update(cx, SettingsController::close);
    })
    .body(body);
    if let Some(label) = body_scroll_a11y {
        shell = shell.body_scroll_a11y_label(label);
    }
    #[cfg(test)]
    let shell = shell
        .debug_selector("settings-panel-bounds")
        .rail_debug_selector("settings-rail-bounds")
        .pane_debug_selector("settings-pane-bounds");
    shell.render(&theme, ui, cx)
}

pub(in crate::app) fn render_language_menu(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let mut list = theme::scroll_area("language-menu-scroll", &theme)
        .a11y_label(i18n.t("a11y.scroll_language_menu"))
        .w_full()
        .max_h_viewport(px(320.))
        .scrollbar_inset(px(6.))
        .viewport_style(|s| s.p_1().v_flex().gap(px(2.)));
    let hover_bg = theme.hover_bg();
    let row_h = theme.control_height(theme::ControlSize::Medium);
    for locale in Locale::ALL {
        let selected = i18n.locale() == locale;
        let id = SharedString::from(format!("locale-{}", locale.code()));
        let target = settings.clone();
        let weight = if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        };
        let bg = if selected {
            theme.dock_selected()
        } else {
            theme.card()
        };
        // Keep Role::MenuItem so Windows UIA retains InvokePattern.
        let row = theme::menu_item(
            id,
            locale.endonym(),
            false,
            &theme,
            move |_e, _w, cx| {
                target.update(cx, |ctrl, cx| ctrl.choose_locale(locale, cx));
            },
        );
        let row = row.w_full().h(row_h).px(px(10.));
        let row = row.rounded(theme.radius_control()).font(theme::ui_font());
        let row = row
            .text_size(theme.body_size())
            .line_height(theme.control_line_height())
            .font_weight(weight)
            .h_flex()
            .justify_between()
            .gap(px(8.))
            .whitespace_nowrap();
        let row = row
            .bg(bg)
            .when(selected, |row| row.text_color(theme.selected_ink()))
            .when(!selected, move |item| item.hover(move |s| s.bg(hover_bg)))
            .when(selected, |item| {
                let check = theme::icons::check()
                    .size(px(14.))
                    .flex_none()
                    .text_color(theme.selected_ink());
                item.child(check)
            });
        list = list.child(row);
    }
    theme::menu("language-menu", i18n.t("settings.language"), &theme, ui, cx)
        .w(px(240.))
        .p_0()
        .overflow_hidden()
        .child(list)
}

fn settings_rail_header(
    props: &SettingsLayerProps<'_>,
    query: Entity<InputState>,
) -> impl IntoElement + use<> {
    let name = props.session.map_or_else(
        || props.i18n.t("dock.user_fallback"),
        |session| session.display_name.clone(),
    );
    let initial = name.chars().next().unwrap_or('F').to_string();
    let target = props.settings.clone();
    let search = div().w_full().px(px(12.)).pb(px(10.)).child(
        theme::SearchField::new(
            "settings-search",
            props.i18n.t("settings.search"),
            query,
        )
        .placeholder(props.i18n.t("settings.search"))
        .clear_button(
            props.i18n.t("library.clear_search"),
            move |_e, _w, cx| {
                target.update(cx, SettingsController::clear_query);
            },
        ),
    );
    v_flex()
        .w_full()
        .flex_none()
        .child(profile_block(props, &name, &initial))
        .child(search)
        .child(div().px(px(12.)).child(theme::h_divider()))
}

fn profile_block(
    props: &SettingsLayerProps<'_>,
    name: &str,
    initial: &str,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let helper_size = theme.helper_size();
    let name_line = div().font(theme::ui_font()).text_size(theme.body_size());
    let name_line = name_line
        .line_height(theme.control_line_height())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
        .child(theme::selectable::label(name.to_string()));
    let plan_line = div().font(theme::ui_font()).text_size(helper_size);
    let plan_line = plan_line
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
        .child(theme::selectable::label(
            props.i18n.t(props.plan.label_key()),
        ));
    let info = v_flex().flex_1().min_w_0().gap(px(2.));
    let info = info.child(name_line).child(plan_line);
    let row = h_flex().w_full().px(px(12.)).pt(px(14.)).pb(px(10.));
    row.gap(px(10.))
        .child(initial_mark(theme, initial, px(32.)))
        .child(info)
}

fn settings_links(
    props: &SettingsLayerProps<'_>,
    active_page: Page,
    query: &str,
) -> impl IntoElement + use<> {
    let mut column = v_flex().w_full().gap(px(2.));
    let mut any_visible = false;
    if group_visible(props.i18n, TOP, query) {
        any_visible = true;
        column = column.child(link_list(props, TOP, active_page, query));
    }
    let dev_group = dev_surface_enabled().then_some(&DEV_GROUP);
    for (title, pages) in GROUPS.iter().chain(dev_group) {
        if !group_visible(props.i18n, pages, query) {
            continue;
        }
        any_visible = true;
        column = column
            .child(group_label(props.theme, props.i18n.t(title)))
            .child(link_list(props, pages, active_page, query));
    }
    let section_shortcuts = visible_section_shortcuts(props, query);
    if !section_shortcuts.is_empty() {
        any_visible = true;
        let mut list = v_flex().w_full().gap(px(2.));
        for (id, label, section) in section_shortcuts {
            list = list.child(section_shortcut_link(
                props.settings,
                id,
                label,
                section,
                props.theme,
            ));
        }
        column = column
            .child(group_label(props.theme, props.i18n.t("dock.more")))
            .child(list);
    }
    if group_visible(props.i18n, BOTTOM, query) {
        any_visible = true;
        column = column
            .child(div().my(px(8.)).px(px(4.)).child(theme::h_divider()))
            .child(link_list(props, BOTTOM, active_page, query));
    }
    if !any_visible {
        let helper_size = props.theme.helper_size();
        let empty = div()
            .px(px(10.))
            .py(px(12.))
            .font(theme::ui_font())
            .text_size(helper_size)
            .line_height(helper_size * 1.5)
            .text_color(props.theme.muted())
            .whitespace_normal()
            .child(theme::selectable::label(props.i18n.t("search.empty")));
        #[cfg(test)]
        let empty = empty.debug_selector(|| "settings-search-empty".to_owned());
        column = column.child(empty);
    }
    column
}

fn link_list(
    props: &SettingsLayerProps<'_>,
    pages: &[Page],
    active_page: Page,
    query: &str,
) -> impl IntoElement + use<> {
    let mut list = v_flex().w_full().gap(px(2.));
    for &page in pages {
        let label = props.i18n.t(page.key());
        if matches_query(&label, query) {
            list = list.child(nav_link(
                props.settings,
                page,
                label,
                active_page == page,
                props.theme,
            ));
        }
    }
    list
}

fn nav_link(
    settings: &Entity<SettingsController>,
    page: Page,
    label: String,
    selected: bool,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let id = SharedString::from(format!("settings-{}", page.key()));
    let (hover_bg, hover_ink) = (theme.dock_hover(), theme.ink());
    let weight = if selected {
        FontWeight::MEDIUM
    } else {
        FontWeight::NORMAL
    };
    let fg = if selected {
        theme.selected_ink()
    } else {
        theme.muted()
    };
    let bg = if selected {
        theme.dock_selected()
    } else {
        theme.dock()
    };
    let target = settings.clone();
    // Omit radio/toggled/selected ARIA roles so UIA keeps InvokePattern.
    let link = theme::interactive(id, label.clone(), &theme)
        .w_full()
        .h_flex();
    let link = link
        .h(theme.control_height(theme::ControlSize::Medium))
        .px(px(10.))
        .rounded(theme.radius_control())
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height());
    let label_el = div()
        .min_w_0()
        .flex_1()
        .whitespace_nowrap()
        .truncate()
        .child(label);
    let link = link
        .font_weight(weight)
        .text_color(fg)
        .bg(bg)
        .when(!selected, move |row| {
            row.hover(move |s| s.bg(hover_bg).text_color(hover_ink))
        })
        .child(label_el)
        .on_click(move |_e, _w, cx| {
            target.update(cx, |ctrl, cx| ctrl.select_page(page, cx));
        });
    #[cfg(test)]
    let link =
        link.debug_selector(move || format!("settings-nav-{}", page.key()));
    link
}

/// Controller-owned inputs rendered by individual settings pages.
struct BodyFields {
    font_size: Entity<InputState>,
    local_engine: LocalEngineFields,
}

fn settings_body(
    props: SettingsLayerProps<'_>,
    page: Page,
    picker: Picker,
    fields: BodyFields,
    store_root: PathBuf,
) -> AnyElement {
    match page {
        Page::Account => render_account_body(AccountBodyProps {
            settings: props.settings,
            session: props.session,
            plan: props.plan,
            credits: props.credits,
            i18n: props.i18n,
            theme: props.theme,
        })
        .into_any_element(),
        Page::Appearance => render_appearance_body(AppearanceBodyProps {
            settings: props.settings,
            picker,
            font_size_field: fields.font_size,
            prefs: props.prefs,
            i18n: props.i18n,
            ui: props.ui,
            theme: props.theme,
        })
        .into_any_element(),
        Page::About => props.about_body,
        Page::LocalEngine => {
            render_local_engine_body(&fields.local_engine, props.i18n)
                .into_any_element()
        }
        Page::Data => {
            data_body(props.settings, props.prefs, props.i18n, store_root)
                .children(props.environment)
                .into_any_element()
        }
        Page::General => general_body(
            props.settings,
            picker,
            props.prefs,
            props.i18n,
            props.ui,
        )
        .into_any_element(),
    }
}

fn general_body(
    settings: &Entity<SettingsController>,
    picker: Picker,
    prefs: &Preferences,
    i18n: &I18n,
    ui: &UiContext,
) -> gpui::Div {
    let target = settings.clone();
    let language_control = theme::SelectField::new(
        "language-button",
        i18n.t("settings.language"),
        Locale::endonym(i18n.locale()).to_string(),
    )
    .width(px(220.))
    .expanded(picker == Picker::Language)
    .anchor("language-button", ui)
    .on_click(move |_e, _w, cx| {
        target.update(cx, |ctrl, cx| ctrl.toggle_picker(Picker::Language, cx));
    });
    let section = theme::SettingSection::new("")
        .child(theme::SettingRow::new(
            i18n.t("settings.language"),
            language_control,
        ))
        .child(toggle_row(
            settings,
            i18n,
            "pref-notify",
            "settings.notify",
            prefs.notify_browser,
            PrefToggle::Notify,
        ))
        .child(toggle_row(
            settings,
            i18n,
            "pref-launch",
            "settings.launch_at_login",
            prefs.launch_at_login,
            PrefToggle::LaunchAtLogin,
        ))
        .child(toggle_row(
            settings,
            i18n,
            "pref-creation",
            "dock.creation",
            prefs.creation_enabled,
            PrefToggle::Creation,
        ));
    v_flex().w_full().child(section)
}

fn data_body(
    settings: &Entity<SettingsController>,
    prefs: &Preferences,
    i18n: &I18n,
    store_root: PathBuf,
) -> gpui::Div {
    let guardian_row = toggle_row(
        settings,
        i18n,
        "pref-guardian",
        "settings.guardian",
        !prefs.guardian_opt_out,
        PrefToggle::Guardian,
    )
    .description(i18n.t("settings.guardian_help"));
    let telemetry_row = toggle_row(
        settings,
        i18n,
        "pref-telemetry",
        "settings.telemetry",
        !prefs.telemetry_opt_out,
        PrefToggle::Telemetry,
    )
    .description(i18n.t("settings.telemetry_help"));
    let open_btn =
        theme::Button::new("data-open-folder", i18n.t("settings.open_folder"))
            .size(theme::ControlSize::Small)
            .min_width(px(72.))
            .on_click(move |_e, _w, cx| {
                let _ = flowy_core::fs::create_dir_all(&store_root);
                cx.open_with_system(&store_root);
            });
    let folder_row =
        theme::SettingRow::new(i18n.t("settings.local_data"), open_btn)
            .description(i18n.t("settings.local_data_help"));
    v_flex().w_full().child(
        theme::SettingSection::new("")
            .child(guardian_row)
            .child(telemetry_row)
            .child(folder_row),
    )
}

fn toggle_row(
    settings: &Entity<SettingsController>,
    i18n: &I18n,
    id: &'static str,
    key: &'static str,
    on: bool,
    which: PrefToggle,
) -> theme::SettingRow {
    let target = settings.clone();
    let switch =
        theme::Switch::new(id, i18n.t(key), on).on_change(move |_v, _w, cx| {
            target.update(cx, |_, cx| {
                SettingsController::emit_event(
                    SettingsEvent::TogglePref(which),
                    cx,
                );
            });
        });
    theme::SettingRow::new(i18n.t(key), switch)
}

fn visible_section_shortcuts(
    props: &SettingsLayerProps<'_>,
    query: &str,
) -> Vec<(&'static str, String, SettingsEvent)> {
    let mut entries = vec![
        (
            "automation",
            "dock.automation",
            SettingsEvent::OpenSection(Section::Automation),
        ),
        (
            "personalization",
            "more.personal",
            SettingsEvent::OpenSection(Section::More),
        ),
        (
            "environment",
            "env.popover_title",
            SettingsEvent::OpenEnvironment,
        ),
    ];
    if props.prefs.creation_enabled {
        entries.push((
            "creation",
            "dock.creation",
            SettingsEvent::OpenSection(Section::Creation),
        ));
    }
    entries
        .into_iter()
        .filter_map(|(id, key, section)| {
            let label = props.i18n.t(key);
            matches_query(&label, query).then_some((id, label, section))
        })
        .collect()
}

fn section_shortcut_link(
    settings: &Entity<SettingsController>,
    id: &'static str,
    label: String,
    action: SettingsEvent,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let elem_id = SharedString::from(format!("settings-open-{id}"));
    let (hover_bg, hover_ink) = (theme.dock_hover(), theme.ink());
    let target = settings.clone();
    theme::interactive(elem_id, label.clone(), &theme)
        .w_full()
        .h_flex()
        .h(theme.control_height(theme::ControlSize::Medium))
        .px(px(10.))
        .gap(px(6.))
        .rounded(theme.radius_control())
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.muted())
        .bg(theme.dock())
        .hover(move |row| row.bg(hover_bg).text_color(hover_ink))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .whitespace_nowrap()
                .truncate()
                .child(label),
        )
        .child(
            theme::icons::arrow_up_right()
                .size(px(12.))
                .flex_none()
                .text_color(theme.muted()),
        )
        .on_click(move |_e, _w, cx| {
            target.update(cx, |_, cx| {
                SettingsController::emit_event(action.clone(), cx);
            });
        })
}

fn group_visible(i18n: &I18n, pages: &[Page], query: &str) -> bool {
    pages
        .iter()
        .any(|page| matches_query(&i18n.t(page.key()), query))
}

fn matches_query(label: &str, query: &str) -> bool {
    query.is_empty() || label.to_lowercase().contains(&query.to_lowercase())
}

fn group_label(theme: ResolvedTheme, text: String) -> impl IntoElement {
    let helper_size = theme.helper_size();
    let el = div()
        .px(px(10.))
        .pt(px(12.))
        .pb(px(4.))
        .font(theme::ui_font());
    el.text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .child(theme::selectable::label(text))
}

pub(super) fn initial_mark(
    theme: ResolvedTheme,
    initial: &str,
    size: Pixels,
) -> impl IntoElement {
    let font_size = if size > px(40.) {
        theme.page_title_size()
    } else {
        theme.body_size()
    };
    let circle = h_flex().size(size).flex_none().rounded_full();
    circle
        .justify_center()
        .bg(theme.fill())
        .text_color(theme.on_fill())
        .font(theme::ui_font())
        .text_size(font_size)
        .font_weight(FontWeight::MEDIUM)
        .child(initial.to_string())
}

/// Renders the active settings picker dropdown menu (`language`, `accent`, or
/// `density`), returning `(overlay_id, anchor_id, content)`.
pub(in crate::app) fn render_picker_menu(
    picker: Picker,
    settings: &Entity<SettingsController>,
    prefs: &Preferences,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Option<(&'static str, &'static str, AnyElement)> {
    match picker {
        Picker::Language => Some((
            "language-menu",
            "language-button",
            render_language_menu(settings, i18n, theme, ui, cx)
                .into_any_element(),
        )),
        Picker::Accent => Some((
            "accent-menu",
            "accent-button",
            super::appearance_view::render_accent_menu(
                settings,
                prefs.accent,
                i18n,
                theme,
                ui,
                cx,
            )
            .into_any_element(),
        )),
        Picker::Density => Some((
            "density-menu",
            "density-button",
            super::appearance_view::render_density_menu(
                settings,
                prefs.density,
                i18n,
                theme,
                ui,
                cx,
            )
            .into_any_element(),
        )),
        Picker::None => None,
    }
}
