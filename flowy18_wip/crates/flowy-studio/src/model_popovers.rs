//! Declarative model-tier info and selector popovers anchored above the
//! composer model trigger.

use std::sync::Arc;

use flowy_agent::Model;
use flowy_i18n::I18n;
use flowy_ui::prelude::*;
use flowy_ui::{self as theme, UiContext};
use gpui::{
    App, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};

use crate::panel::{TierPick, TierView};

/// Callback invoked when the user activates an action button inside a model
/// popover.
pub type ModelPopoverActionCallback =
    Arc<dyn Fn(&mut Window, &mut App) + Send + Sync + 'static>;

/// Callback invoked when the user clicks a model tier row in
/// [`ModelMenuPopover`].
pub type ModelTierSelectCallback =
    Arc<dyn Fn(TierPick, &mut Window, &mut App) + Send + Sync + 'static>;

/// Introductory info popover explaining model tiers and upgrade options.
#[derive(IntoElement)]
pub struct ModelInfoPopover {
    pub i18n: I18n,
    pub on_got_it: ModelPopoverActionCallback,
    pub on_upgrade: ModelPopoverActionCallback,
}

impl RenderOnce for ModelInfoPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let on_got_it = self.on_got_it;
        let on_upgrade = self.on_upgrade;
        div()
            .id("model-info")
            .occlude()
            .w(px(320.))
            .bg(theme.card())
            .border_1()
            .border_color(theme.modal_border())
            .rounded(theme.radius_card())
            .shadow_md()
            .p(theme.space(16.))
            .flex()
            .flex_col()
            .gap(theme.space(12.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(theme.space(8.))
                    .child(theme::icons::sparkles())
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(theme.section_title_size())
                            .font_weight(FontWeight::MEDIUM)
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                self.i18n.t("model.title"),
                            )),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(theme.body_size())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(self.i18n.t("model.body"))),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(theme.space(8.))
                    .child(
                        theme::Button::new(
                            "model-got-it",
                            self.i18n.t("model.got_it"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(
                            move |_event, window, cx| {
                                on_got_it(window, cx);
                            },
                        ),
                    )
                    .child(
                        theme::Button::new(
                            "model-upgrade-now",
                            self.i18n.t("model.upgrade"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .on_click(
                            move |_event, window, cx| {
                                on_upgrade(window, cx);
                            },
                        ),
                    ),
            )
    }
}

/// Scrollable model-tier selector menu anchored above the composer model
/// trigger button.
#[derive(IntoElement)]
pub struct ModelMenuPopover {
    pub tiers: Vec<TierView>,
    pub catalog_loading: bool,
    pub max_height_px: f32,
    pub ui: UiContext,
    pub i18n: I18n,
    pub on_select_tier: ModelTierSelectCallback,
    pub on_refresh_models: ModelPopoverActionCallback,
}

impl RenderOnce for ModelMenuPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let outer = theme::menu(
            "model-list-content",
            self.i18n.t("model.menu_title"),
            &theme,
            &self.ui,
            cx,
        )
        .occlude()
        .w(px(368.))
        .p_0()
        .overflow_hidden();

        let pad = theme.space(8.);
        let gap = theme.space(4.);
        let mut menu = theme::scroll_area("model-menu-scroll", &theme)
            .a11y_label(self.i18n.t("a11y.scroll_model_menu"))
            .debug_selector(|| "model-menu-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(self.max_height_px))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap));

        let mut dev_section_started = false;
        let mut local_section_started = false;
        for row in &self.tiers {
            let tier = row.tier;
            let selected = row.selected;
            let locked = row.locked || row.unavailable;
            let pro_badge = row.pro_badge;
            let unavailable = row.unavailable;
            let herdsman = row.local_model.is_some();
            let dev_badge = tier == Model::Local && !herdsman;
            if dev_badge && !dev_section_started {
                dev_section_started = true;
                menu = menu.child(theme::h_divider());
            }
            if herdsman && !local_section_started {
                local_section_started = true;
                menu = menu.child(theme::h_divider());
            }
            // Resolve labels from `self.i18n` at render time so locale
            // switches update menu rows immediately. A Herdsman row carries
            // the engine's model name instead of a product tier.
            let label = match row.title.as_deref() {
                Some(title) if !title.is_empty() => title.to_owned(),
                _ => self.i18n.t(tier.name_key()),
            };
            let detail = if unavailable {
                self.i18n.t("model.unavailable")
            } else {
                match row.subtitle.as_deref() {
                    Some(subtitle) if !subtitle.is_empty() => {
                        subtitle.to_owned()
                    }
                    _ => self.i18n.t(tier.detail_key()),
                }
            };
            let row_id = match row.local_model.as_deref() {
                Some(id) => SharedString::from(format!(
                    "tier-herdsman-{}",
                    row_token(id)
                )),
                None => SharedString::from(format!("tier-{}", tier_key(tier))),
            };
            let local_model = row.local_model.clone();
            let on_select_tier = Arc::clone(&self.on_select_tier);
            let soft_bg = if selected {
                theme.selected_bg()
            } else {
                theme.hover_bg()
            };
            let title = div()
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    theme::icons::sliders_horizontal()
                        .size(px(13.))
                        .flex_none()
                        .text_color(if !locked && selected {
                            theme.status_active()
                        } else {
                            theme.muted()
                        }),
                )
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(theme.body_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if locked {
                            theme.muted()
                        } else {
                            theme.ink()
                        })
                        .child(label.clone()),
                )
                .when(pro_badge, |title| {
                    title.child(tier_badge(self.i18n.t("model.pro"), &theme))
                })
                .when(dev_badge, |title| {
                    title.child(tier_badge(
                        self.i18n.t("model.dev_badge"),
                        &theme,
                    ))
                })
                .when(herdsman, |title| {
                    title.child(tier_badge(
                        self.i18n.t("model.local_badge"),
                        &theme,
                    ))
                });
            let title_row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(title)
                .when(selected, |row| {
                    row.child(
                        theme::icons::check()
                            .size(px(13.))
                            .flex_none()
                            .text_color(theme.status_active()),
                    )
                });
            menu = menu.child(
                // Keep clickable tier rows as `Role::Button` without
                // `aria_selected`: accesskit_consumer 0.38 requires
                // `is_selected().is_none()` for `is_invocable()` to expose
                // Windows UIA `InvokePattern`.
                theme::interactive(row_id, label, &theme)
                    .w_full()
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_control())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(selected && !locked, |row| {
                        row.bg(theme.selected_bg())
                    })
                    .when(!locked, |row| {
                        row.cursor_pointer().hover(move |row| row.bg(soft_bg))
                    })
                    .child(title_row)
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(theme.helper_size())
                            .text_color(theme.muted())
                            .whitespace_normal()
                            .child(detail),
                    )
                    .on_click(move |_, window, cx| {
                        on_select_tier(
                            TierPick {
                                tier,
                                local_model: local_model.clone(),
                            },
                            window,
                            cx,
                        );
                    }),
            );
        }

        // The embedded font has no "↻" glyph, so draw the refresh icon as an
        // SVG instead of relying on a Unicode character.
        let on_refresh_models = self.on_refresh_models;
        menu = menu.child(theme::h_divider()).child(
            theme::menu_item(
                "refresh-cloud-models",
                self.i18n.t("model.refresh"),
                self.catalog_loading,
                &theme,
                move |_, window, cx| {
                    on_refresh_models(window, cx);
                },
            )
            .w_full()
            .px(theme.space(12.))
            .py(px(6.))
            .rounded(theme.radius_control())
            .font(theme::ui_font())
            .text_size(theme.helper_size())
            .text_color(theme.muted())
            .flex()
            .items_center()
            .gap(theme.space(6.))
            .child(
                theme::icons::refresh_cw()
                    .size(px(12.))
                    .text_color(theme.muted()),
            ),
        );
        outer.child(menu)
    }
}

#[track_caller]
fn tier_badge(text: String, theme: &theme::ResolvedTheme) -> impl IntoElement {
    div()
        .px(theme.space(6.))
        .py(px(1.))
        .rounded(theme.radius_pill())
        .bg(theme.soft())
        .font(theme::ui_font())
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(crate::selectable::label(text))
}

fn row_token(id: &str) -> String {
    id.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '.' | '_') {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

const fn tier_key(tier: Model) -> &'static str {
    match tier {
        Model::Max => "max",
        Model::Standard => "standard",
        Model::Lite => "lite",
        Model::Flex => "flex",
        Model::Local => "local",
    }
}
