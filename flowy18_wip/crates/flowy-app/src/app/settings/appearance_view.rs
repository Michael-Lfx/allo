//! Pure Settings Appearance page, Activity floater, and Accent/Density menus.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Entity, FontWeight, SharedString, div, prelude::*, px,
};
use gpui_kit::base::input::InputState;

use super::controller::{
    Picker, PrefToggle, SettingsController, SettingsEvent,
};
use crate::i18n::I18n;
use crate::prefs::{Accent, Density, Preferences, ThemeMode};

/// Inputs required to render the Settings Appearance page.
pub(super) struct AppearanceBodyProps<'a> {
    pub(super) settings: &'a Entity<SettingsController>,
    pub(super) picker: Picker,
    pub(super) font_size_field: Entity<InputState>,
    pub(super) prefs: &'a Preferences,
    pub(super) i18n: &'a I18n,
    pub(super) ui: &'a UiContext,
    pub(super) theme: ResolvedTheme,
}

pub(super) fn render_appearance_body(
    props: AppearanceBodyProps<'_>,
) -> gpui::Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(theme_block(&props))
        .child(
            theme::SettingSection::new("")
                .top_divider()
                .child(accent_block(&props))
                .child(font_block(
                    props.i18n,
                    props.theme,
                    props.font_size_field.clone(),
                ))
                .child(density_block(&props))
                .child(activity_block(props.settings, props.prefs, props.i18n)),
        )
}

pub(in crate::app) fn render_activity_floater(
    i18n: &I18n,
    theme: ResolvedTheme,
) -> impl IntoElement {
    let helper_size = theme.helper_size();
    let title = div()
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme.ink())
        .child(theme::selectable::label(i18n.t("look.activity")));
    let body = div()
        .font(theme::ui_font())
        .text_size(helper_size)
        .line_height(helper_size * 1.5)
        .text_color(theme.muted())
        .whitespace_normal()
        .child(theme::selectable::label(i18n.t("look.idle")));
    let card = div()
        .id("activity-floater")
        .w(px(240.))
        .max_w_full()
        .p(px(12.))
        .rounded(theme.radius_card())
        .bg(theme.card())
        .border_1()
        .border_color(theme.modal_border())
        .shadow_md()
        .flex()
        .flex_col()
        .gap(px(4.))
        .when(cfg!(test), |el| {
            el.debug_selector(|| "activity-floater-bounds".to_owned())
        })
        .child(title)
        .child(body);
    // Position via a full-size non-occluding flex overlay rather than
    // `.absolute().bottom().right()` so window resizes never misalign it.
    div()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .p(px(24.))
        .flex()
        .items_end()
        .justify_end()
        .child(card)
}

pub(in crate::app) fn render_accent_menu(
    settings: &Entity<SettingsController>,
    current: Accent,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let mut menu =
        theme::menu("accent-menu", i18n.t("look.accent"), &theme, ui, cx)
            .w(px(220.));
    let hover_bg = theme.hover_bg();
    for accent in Accent::ALL {
        let selected = current == accent;
        let id = SharedString::from(format!("accent-{}", accent.key()));
        let target = settings.clone();
        // Keep Role::MenuItem (never radio items) so UIA keeps InvokePattern.
        let row = theme::menu_item_with_icon(
            id,
            i18n.t(accent.key()),
            dot(theme, accent),
            false,
            &theme,
            move |_event, _window, cx| {
                target.update(cx, |ctrl, cx| ctrl.set_accent(accent, cx));
            },
        )
        .w_full()
        .h(theme.control_height(theme::ControlSize::Medium))
        .px(px(10.))
        .rounded(theme.radius_control())
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .flex()
        .items_center()
        .gap(px(8.))
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.card()
        })
        .when(selected, |row| row.text_color(theme.selected_ink()))
        .when(!selected, move |item| item.hover(move |s| s.bg(hover_bg)));
        menu = menu.child(row);
    }
    menu
}

pub(in crate::app) fn render_density_menu(
    settings: &Entity<SettingsController>,
    current: Density,
    i18n: &I18n,
    theme: ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let mut menu =
        theme::menu("density-menu", i18n.t("look.density"), &theme, ui, cx)
            .w(px(220.));
    let hover_bg = theme.hover_bg();
    for density in Density::ALL {
        let selected = current == density;
        let id = SharedString::from(format!("density-{}", density.key()));
        let target = settings.clone();
        // Keep Role::MenuItem (never radio items) so UIA keeps InvokePattern.
        let row = theme::menu_item(
            id,
            i18n.t(density.key()),
            false,
            &theme,
            move |_event, _window, cx| {
                target.update(cx, |ctrl, cx| ctrl.set_density(density, cx));
            },
        )
        .w_full()
        .h(theme.control_height(theme::ControlSize::Medium))
        .px(px(10.))
        .rounded(theme.radius_control())
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .flex()
        .items_center()
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.card()
        })
        .when(selected, |row| row.text_color(theme.selected_ink()))
        .when(!selected, move |item| item.hover(move |s| s.bg(hover_bg)));
        menu = menu.child(row);
    }
    menu
}

fn theme_block(props: &AppearanceBodyProps<'_>) -> impl IntoElement {
    theme::SettingSection::new(props.i18n.t("look.theme"))
        .description(props.i18n.t("look.theme_body"))
        .divided_rows(false)
        .child(
            div()
                .pt(px(4.))
                .flex()
                .flex_wrap()
                .gap(px(12.))
                .child(theme_card(props, ThemeMode::Light))
                .child(theme_card(props, ThemeMode::Dark))
                .child(theme_card(props, ThemeMode::Auto)),
        )
}

fn theme_card(
    props: &AppearanceBodyProps<'_>,
    mode: ThemeMode,
) -> impl IntoElement {
    let theme = props.theme;
    let selected = props.prefs.theme == mode;
    let id = SharedString::from(format!("theme-{}", mode.key()));
    let hover_border = theme.control_border_hover();
    let hover_bg = theme.hover_bg();
    let target = props.settings.clone();
    // Omit `Role::RadioButton` and `.aria_toggled(...)` so
    // `accesskit_consumer::is_invocable()` keeps Windows UIA InvokePattern.
    let card = theme::interactive(id, props.i18n.t(mode.key()), &theme)
        .w(px(108.))
        .h(px(76.))
        .rounded(theme.radius_tile())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .bg(if selected {
            theme.selected_bg()
        } else {
            theme.card()
        })
        .border_1()
        .border_color(if selected {
            theme.selected_ink()
        } else {
            theme.control_border()
        })
        .when(selected, gpui::Styled::border_2)
        .when(!selected, move |el| {
            el.hover(move |s| s.border_color(hover_border).bg(hover_bg))
        })
        .child(theme_icon(mode, theme))
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(theme.ink())
                .child(props.i18n.t(mode.key())),
        )
        .on_click(move |_event, _window, cx| {
            target.update(cx, |ctrl, cx| ctrl.set_theme_mode(mode, cx));
        });
    #[cfg(test)]
    let card =
        card.debug_selector(move || format!("appearance-{}", mode.key()));
    card
}

fn accent_block(props: &AppearanceBodyProps<'_>) -> impl IntoElement {
    let target = props.settings.clone();
    let control = theme::SelectField::new(
        "accent-button",
        props.i18n.t("look.accent"),
        props.i18n.t(props.prefs.accent.key()),
    )
    .leading(dot(props.theme, props.prefs.accent))
    .width(px(220.))
    .expanded(props.picker == Picker::Accent)
    .anchor("accent-button", props.ui)
    .on_click(move |_event, _window, cx| {
        target.update(cx, |ctrl, cx| ctrl.toggle_picker(Picker::Accent, cx));
    });
    theme::SettingRow::new(props.i18n.t("look.accent"), control)
        .description(props.i18n.t("look.accent_body"))
}

fn font_block(
    i18n: &I18n,
    theme: ResolvedTheme,
    font_size_field: Entity<InputState>,
) -> impl IntoElement {
    let field = theme::TextField::new(
        "font-size",
        i18n.t("look.font"),
        font_size_field,
    )
    .w(px(76.));
    let unit = div()
        .font(theme::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.muted())
        .child(theme::selectable::label(i18n.t("look.unit")));
    theme::SettingRow::new(
        i18n.t("look.font"),
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(field)
            .child(unit),
    )
    .description(i18n.t("look.font_body"))
}

fn density_block(props: &AppearanceBodyProps<'_>) -> impl IntoElement {
    let target = props.settings.clone();
    let control = theme::SelectField::new(
        "density-button",
        props.i18n.t("look.density"),
        props.i18n.t(props.prefs.density.key()),
    )
    .width(px(220.))
    .expanded(props.picker == Picker::Density)
    .anchor("density-button", props.ui)
    .on_click(move |_event, _window, cx| {
        target.update(cx, |ctrl, cx| ctrl.toggle_picker(Picker::Density, cx));
    });
    theme::SettingRow::new(props.i18n.t("look.density"), control)
        .description(props.i18n.t("look.density_body"))
}

fn activity_block(
    settings: &Entity<SettingsController>,
    prefs: &Preferences,
    i18n: &I18n,
) -> impl IntoElement {
    let target = settings.clone();
    theme::SettingRow::new(
        i18n.t("look.activity"),
        theme::Switch::new(
            "pref-activity",
            i18n.t("look.activity"),
            prefs.activity,
        )
        .on_change(move |_checked, _window, cx| {
            target.update(cx, |_, cx| {
                SettingsController::emit_event(
                    SettingsEvent::TogglePref(PrefToggle::Activity),
                    cx,
                );
            });
        }),
    )
    .description(i18n.t("look.activity_body"))
}

fn dot(theme: ResolvedTheme, accent: Accent) -> impl IntoElement {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .bg(theme.swatch(accent))
}

fn theme_icon(mode: ThemeMode, theme: ResolvedTheme) -> AnyElement {
    let icon = match mode {
        ThemeMode::Light => theme::icons::sun(),
        ThemeMode::Dark => theme::icons::moon(),
        ThemeMode::Auto => theme::icons::monitor(),
    };
    icon.size(px(16.))
        .text_color(theme.ink())
        .into_any_element()
}
