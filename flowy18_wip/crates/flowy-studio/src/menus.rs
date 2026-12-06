//! Local environment status popover and shared floating card helper.

use std::sync::Arc;

use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{
    App, FontWeight, IntoElement, Stateful, Window, div, prelude::*, px,
};

/// Callback invoked when the user toggles L3 semantic verification from
/// [`EnvStatusPopover`].
pub type ToggleSemanticVerifyHandler =
    Arc<dyn Fn(&mut Window, &mut App) + Send + Sync + 'static>;

/// Shared floating card shell for compact Studio popovers.
#[must_use]
pub fn popover_card(
    id: &'static str,
    width: f32,
    padding: f32,
    gap: f32,
    theme: theme::ResolvedTheme,
) -> Stateful<gpui::Div> {
    div()
        .id(id)
        .occlude()
        .w(px(width))
        .p(theme.space(padding))
        .rounded(theme.radius_card())
        .bg(theme.card())
        .border_1()
        .border_color(theme.modal_border())
        .shadow_md()
        .flex()
        .flex_col()
        .gap(px(gap))
}

/// Pure declarative local environment status popover card.
#[derive(IntoElement)]
pub struct EnvStatusPopover {
    pub local_env: crate::ports::LocalEnvSnapshot,
    pub i18n: flowy_i18n::I18n,
    pub on_toggle_semantic_verify: ToggleSemanticVerifyHandler,
}

impl RenderOnce for EnvStatusPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let env = &self.local_env;
        let l3_enabled = env.semantic_verify_enabled;
        let ready = matches!(env.overall, crate::ports::EnvSeverity::Ready);
        let status_pill = if ready {
            theme::StatusPill::new(self.i18n.t("env.pill_ready")).success()
        } else {
            theme::StatusPill::new(self.i18n.t("env.pill_attention")).warning()
        };
        let mut card = popover_card("env-status-card", 300.0, 14.0, 8.0, theme)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(theme.helper_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(crate::selectable::label(
                                self.i18n.t("env.popover_title"),
                            )),
                    )
                    .child(status_pill),
            )
            .child(theme::h_divider());

        for check in &env.checks {
            let color = match check.severity {
                crate::ports::EnvSeverity::Ready => theme.status_verified(),
                crate::ports::EnvSeverity::Warning => theme.status_attention(),
            };
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .font(theme::ui_font())
                    .text_size(theme.helper_size())
                    .child(div().text_color(theme.muted()).child(
                        crate::selectable::label(self.i18n.t(check.label_key)),
                    ))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(color)
                            .child(check.detail.resolve(|k| self.i18n.t(k))),
                    ),
            );
        }

        let on_toggle = self.on_toggle_semantic_verify;
        card.child(theme::h_divider()).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(8.))
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .text_color(theme.ink())
                        .child(crate::selectable::label(
                            self.i18n.t("env.toggle_l3_label"),
                        )),
                )
                .child(
                    theme::interactive(
                        "env-toggle-l3",
                        format!(
                            "{} \u{00b7} {}",
                            self.i18n.t("env.toggle_l3_label"),
                            if l3_enabled {
                                self.i18n.t("env.state_on")
                            } else {
                                self.i18n.t("env.state_off")
                            }
                        ),
                        &theme,
                    )
                    .px(theme.space(10.))
                    .py(px(4.))
                    .rounded(theme.radius_pill())
                    .border_1()
                    .border_color(if l3_enabled {
                        theme.status_verified().opacity(0.45)
                    } else {
                        theme.control_border()
                    })
                    .bg(if l3_enabled {
                        theme.status_verified_bg()
                    } else {
                        theme.soft()
                    })
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .font(theme::ui_font())
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if l3_enabled {
                        theme.status_verified()
                    } else {
                        theme.muted()
                    })
                    .cursor_pointer()
                    .hover(move |style| style.bg(theme.dock_hover()))
                    .when(l3_enabled, |pill| {
                        pill.child(theme::icons::check().size(px(11.)))
                    })
                    .child(if l3_enabled {
                        self.i18n.t("env.state_on")
                    } else {
                        self.i18n.t("env.state_off")
                    })
                    .on_click(move |_, window, cx| {
                        on_toggle(window, cx);
                    }),
                ),
        )
    }
}
