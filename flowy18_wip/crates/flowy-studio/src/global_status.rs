//! Shared global status triggers (`env_status_pill`, `credit_pill`) and their
//! anchored popovers (`EnvStatus`, `Credits`) reused by Studio and shell top bars.

use std::sync::Arc;

use flowy_agent::Plan;
use flowy_i18n::I18n;
use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{App, FontWeight, IntoElement, Window, div, prelude::*, px};

use crate::panel::ActivePopover;

/// Action emitted by the shared global status triggers (`env_status_pill`,
/// `credit_pill`) and their anchored popovers (`EnvStatus`, `Credits`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GlobalStatusAction {
    ToggleEnvStatus,
    ToggleCredits,
    SetCreditHover(bool),
    ToggleSemanticVerify,
}

/// Callback invoked for global status pill and popover interactions.
pub type GlobalStatusActionHandler = Arc<
    dyn Fn(GlobalStatusAction, &mut Window, &mut App) + Send + Sync + 'static,
>;

/// Which global status popover card [`GlobalStatusPopoverView`] renders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlobalStatusPopoverKind {
    EnvStatus,
    Credits,
}

impl GlobalStatusPopoverKind {
    #[must_use]
    pub const fn from_active_popover(popover: ActivePopover) -> Option<Self> {
        match popover {
            ActivePopover::EnvStatus => Some(Self::EnvStatus),
            ActivePopover::Credits => Some(Self::Credits),
            _ => None,
        }
    }
}

/// Single-source global status triggers (`env_status_pill` when attention is
/// required + `credit_pill`) shared by Studio and outer shell top bars.
#[derive(IntoElement)]
pub struct GlobalStatusTriggersView {
    pub env_needs_attention: bool,
    pub credits_label: String,
    pub ui: flowy_ui::UiContext,
    pub i18n: I18n,
    pub on_action: GlobalStatusActionHandler,
}

impl RenderOnce for GlobalStatusTriggersView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let env_pill = self.env_needs_attention.then(|| {
            render_env_status_pill(
                &self.i18n,
                &self.ui,
                theme,
                Arc::clone(&self.on_action),
            )
        });
        let credit_pill = render_credit_pill(
            self.credits_label,
            &self.ui,
            theme,
            self.on_action,
        );
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(theme.space(8.))
            .children(env_pill)
            .child(credit_pill)
    }
}

/// Single-source global status popover (`EnvStatus` / `Credits`) mounted
/// locally by Studio or once at window root when the host owns global popovers.
#[derive(IntoElement)]
pub struct GlobalStatusPopoverView {
    pub kind: GlobalStatusPopoverKind,
    pub env_anchor_override: Option<&'static str>,
    pub credits_anchor_override: Option<&'static str>,
    pub local_env: crate::ports::LocalEnvSnapshot,
    pub plan: Plan,
    pub credits: crate::CreditsViewState,
    pub ui: flowy_ui::UiContext,
    pub i18n: I18n,
    pub on_action: GlobalStatusActionHandler,
}

impl RenderOnce for GlobalStatusPopoverView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let rtl = self.i18n.locale().is_rtl();
        match self.kind {
            GlobalStatusPopoverKind::EnvStatus => {
                let on_action = self.on_action;
                let card = crate::menus::EnvStatusPopover {
                    local_env: self.local_env,
                    i18n: self.i18n,
                    on_toggle_semantic_verify: Arc::new(move |window, cx| {
                        on_action(
                            GlobalStatusAction::ToggleSemanticVerify,
                            window,
                            cx,
                        );
                    }),
                };
                theme::popover(
                    "env-status-popover",
                    self.env_anchor_override.unwrap_or("env-status-trigger"),
                    card,
                    &self.ui,
                    window,
                    cx,
                    rtl,
                )
            }
            GlobalStatusPopoverKind::Credits => {
                let credits_label =
                    self.credits.format_label(|key| self.i18n.t(key));
                let card = render_credit_card(
                    self.plan,
                    &self.credits,
                    credits_label,
                    &self.i18n,
                    theme,
                    self.on_action,
                );
                theme::popover(
                    "credit-card",
                    self.credits_anchor_override
                        .unwrap_or("credit-pill-trigger"),
                    card,
                    &self.ui,
                    window,
                    cx,
                    rtl,
                )
            }
        }
    }
}

fn render_env_status_pill(
    i18n: &I18n,
    ui: &flowy_ui::UiContext,
    theme: theme::ResolvedTheme,
    on_action: GlobalStatusActionHandler,
) -> impl IntoElement + use<> {
    let dot_color = theme.status_attention();
    let label = i18n.t("env.pill_attention");
    let caption = theme.text_metrics(theme::TextRole::Caption);
    theme::anchor_trigger(
        theme::interactive("env-status-pill", label.clone(), &theme)
            .h(theme::top_bar_control_height(&theme))
            .px(theme.space(10.))
            .rounded(theme.radius_control())
            .bg(theme.status_attention_bg())
            .flex()
            .items_center()
            .gap(px(6.))
            .font(theme::ui_font())
            .text_size(caption.size)
            .line_height(caption.line_height)
            .font_weight(FontWeight::NORMAL)
            .text_color(theme.status_attention())
            .cursor_pointer()
            .hover(move |style| style.bg(theme.dock_hover()))
            // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
            // `Action::Expand`, so keeping the plain button role stays
            // clickable via Windows UIA.
            .on_click(move |_, window, cx| {
                on_action(GlobalStatusAction::ToggleEnvStatus, window, cx);
            })
            .child(
                div()
                    .size(px(6.))
                    .rounded(theme.radius_pill())
                    .bg(dot_color),
            )
            .child(label),
        "env-status-trigger",
        ui,
    )
}

fn render_credit_pill(
    credits_label: String,
    ui: &flowy_ui::UiContext,
    theme: theme::ResolvedTheme,
    on_action: GlobalStatusActionHandler,
) -> impl IntoElement + use<> {
    let caption = theme.text_metrics(theme::TextRole::Caption);
    let on_click = Arc::clone(&on_action);
    theme::anchor_trigger(
        theme::interactive("credit-pill", credits_label.clone(), &theme)
            .h(theme::top_bar_control_height(&theme))
            .px(theme.space(10.))
            .rounded(theme.radius_control())
            .bg(theme.soft())
            .flex()
            .items_center()
            .gap(theme.space(4.))
            .cursor_pointer()
            .hover(move |pill| pill.bg(theme.dock_hover()))
            .on_click(move |_, window, cx| {
                on_click(GlobalStatusAction::ToggleCredits, window, cx);
            })
            .on_hover(move |hovered: &bool, window, cx| {
                on_action(
                    GlobalStatusAction::SetCreditHover(*hovered),
                    window,
                    cx,
                );
            })
            .child(theme::icons::sparkles().size(px(14.)))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(caption.size)
                    .line_height(caption.line_height)
                    .font_weight(FontWeight::NORMAL)
                    .child(credits_label),
            ),
        "credit-pill-trigger",
        ui,
    )
}

fn render_credit_card(
    plan: Plan,
    credits: &crate::CreditsViewState,
    credits_label: String,
    i18n: &I18n,
    theme: theme::ResolvedTheme,
    on_action: GlobalStatusActionHandler,
) -> impl IntoElement + use<> {
    let mut card = div()
        .id("credit-card")
        .debug_selector(|| "credit-card".to_owned())
        .occlude()
        .w(px(280.))
        .p(theme.space(16.))
        .rounded(theme.radius_card())
        .bg(theme.card())
        .border_1()
        .border_color(theme.modal_border())
        .shadow_md()
        .flex()
        .flex_col()
        .gap(theme.space(12.))
        .on_hover(move |hovered: &bool, window, cx| {
            on_action(GlobalStatusAction::SetCreditHover(*hovered), window, cx);
        })
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.section_title_size())
                .font_weight(FontWeight::MEDIUM)
                .child(crate::selectable::label(i18n.t(plan.label_key()))),
        )
        .child(render_credit_row(
            theme::icons::sparkles(),
            i18n.t("credits.balance"),
            credits_label,
            theme,
        ));
    if let crate::CreditsViewState::Ready { free, daily, .. } = credits {
        if let Some(free) = free {
            card = card.child(render_credit_sub(
                i18n.t("credits.free"),
                Some(crate::credits::grouped(*free)),
                theme,
            ));
        }
        if let Some(daily) = daily {
            card = card.child(render_credit_sub(
                i18n.t("credits.daily"),
                Some(crate::credits::grouped(*daily)),
                theme,
            ));
        }
    }
    card
}

fn render_credit_row(
    mark: theme::icons::Icon,
    label: String,
    value: String,
    theme: theme::ResolvedTheme,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap(theme.space(8.))
        .child(
            div()
                .flex_1()
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(mark)
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(theme.body_size())
                        .child(crate::selectable::label(label)),
                ),
        )
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.body_size())
                .child(crate::selectable::label(value)),
        )
}

fn render_credit_sub(
    label: String,
    value: Option<String>,
    theme: theme::ResolvedTheme,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .justify_between()
        .pl(px(22.))
        .child(
            div()
                .font(theme::ui_font())
                .text_size(theme.helper_size())
                .text_color(theme.muted())
                .child(crate::selectable::label(label)),
        )
        .children(value.map(|text| {
            div()
                .font(theme::ui_font())
                .text_size(theme.helper_size())
                .child(crate::selectable::label(text))
        }))
}
