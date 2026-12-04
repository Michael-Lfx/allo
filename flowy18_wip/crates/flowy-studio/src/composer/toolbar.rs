//! Composer bottom toolbar triggers: `+` menu trigger, workspace picker
//! pill/trigger, model selector pill, and stop/send button.

use std::f32::consts::FRAC_PI_4;

use flowy_ui as theme;
use gpui::{
    AnimationExt, Context, SharedString, SpringAnimation, Transformation,
    Window, div, prelude::*, px, radians,
};

use crate::composer::state::ComposerEvent;
use crate::composer::view::ComposerView;

impl ComposerView {
    pub(crate) fn composer_model_label(&self) -> String {
        if self.state.model_label.is_empty() {
            self.t(self.state.model.name_key())
        } else {
            self.state.model_label.to_string()
        }
    }

    pub(super) fn add_menu_trigger(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let side = self.theme.control_height(theme::ControlSize::Small);
        let open = self.state.add_menu_open;
        let plus_icon =
            if crate::motion::travel_scale(self.theme.motion_policy()) > 0.0 {
                let target = if open { FRAC_PI_4 } else { 0.0_f32 };
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .with_spring(
                        "composer-add-spin",
                        SpringAnimation::new(crate::motion::spring_snappy())
                            .to(target),
                        |el, angle| {
                            el.child(
                                theme::icons::plus()
                                    .size(px(14.))
                                    .with_transformation(
                                        Transformation::rotate(radians(angle)),
                                    ),
                            )
                        },
                    )
                    .into_any_element()
            } else {
                let icon = theme::icons::plus().size(px(14.));
                if open {
                    icon.with_transformation(Transformation::rotate(radians(
                        FRAC_PI_4,
                    )))
                    .into_any_element()
                } else {
                    icon.into_any_element()
                }
            };
        theme::anchor_trigger(
            theme::interactive(
                "composer-add",
                self.t("composer.add_label"),
                &self.theme,
            )
            .debug_selector(|| "composer-add-trigger".to_owned())
            .w(side)
            .h(side)
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(if open {
                self.theme.control_border_hover()
            } else {
                self.theme.control_border()
            })
            .bg(if open {
                self.theme.soft()
            } else {
                self.theme.card()
            })
            .text_color(self.theme.ink())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|style| {
                style
                    .bg(self.theme.soft())
                    .border_color(self.theme.control_border_hover())
            })
            .child(plus_icon)
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ComposerEvent::AddMenu);
            })),
            "composer-add-trigger",
            &self.ui,
        )
    }

    pub(super) fn workspace_picker_trigger(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let open = self.state.workspace_menu_open;
        if self.state.workspace_bound {
            let label = if self.state.workspace_label.is_empty() {
                self.t("composer.workspace_default")
            } else {
                self.state.workspace_label.to_string()
            };
            let aria_label = SharedString::from(format!(
                "{}: {label}",
                self.t("composer.bind_workspace")
            ));
            let bg = self.theme.status_active_bg();
            let fg = self.theme.status_active();
            let pill_trigger = theme::interactive(
                "composer-workspace-pill",
                aria_label,
                &self.theme,
            )
            .debug_selector(|| "composer-workspace-pill".to_owned())
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .text_xs()
            .text_color(fg)
            .cursor_pointer()
            .child(theme::icons::folder_open().size(px(12.)).text_color(fg))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ComposerEvent::WorkspaceMenu);
            }));
            let left_el =
                if let Some(full) = self.state.workspace_full_path.as_ref() {
                    theme::tooltip_trigger(
                        "composer-workspace-tip",
                        pill_trigger,
                        full.to_string(),
                        &self.ui,
                        window,
                        cx,
                        self.i18n.locale().is_rtl(),
                    )
                    .min_w_0()
                    .flex_1()
                    .into_any_element()
                } else {
                    pill_trigger.flex_1().into_any_element()
                };
            let chip = div()
                .id("composer-workspace-chip")
                .debug_selector(|| "composer-workspace-chip".to_owned())
                .min_h(self.theme.control_height(theme::ControlSize::Small))
                .max_w(px(204.))
                .pl(self.theme.space(8.))
                .pr(px(4.))
                .rounded_full()
                .bg(bg)
                .flex()
                .items_center()
                .gap(px(4.))
                .child(left_el)
                .child(
                    theme::interactive(
                        "composer-clear-workspace",
                        self.t("composer.clear_workspace"),
                        &self.theme,
                    )
                    .debug_selector(|| "composer-clear-workspace".to_owned())
                    .size(px(18.))
                    .flex_none()
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|style| style.bg(self.theme.dock_hover()))
                    .child(theme::icons::x().size(px(11.)).text_color(fg))
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(ComposerEvent::ClearWorkspace);
                        },
                    )),
                );
            return theme::anchor_trigger(
                chip,
                "composer-workspace-trigger",
                &self.ui,
            )
            .into_any_element();
        }

        let label = self.t("composer.bind_workspace");
        let chevron = if open {
            theme::icons::chevron_up().size(px(11.))
        } else {
            theme::icons::chevron_down().size(px(11.))
        };
        let (border, bg, fg) = if open {
            (
                self.theme.control_border_hover(),
                self.theme.soft(),
                self.theme.ink(),
            )
        } else {
            (
                self.theme.control_border(),
                self.theme.card(),
                self.theme.muted(),
            )
        };
        let hover_border = self.theme.control_border_hover();
        theme::anchor_trigger(
            theme::interactive(
                "composer-workspace-trigger-btn",
                label.clone(),
                &self.theme,
            )
            .debug_selector(|| "composer-workspace-trigger".to_owned())
            .min_h(self.theme.control_height(theme::ControlSize::Small))
            .px(self.theme.space(8.))
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_xs()
            .text_color(fg)
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .hover(move |style| {
                style
                    .bg(self.theme.soft())
                    .border_color(hover_border)
                    .text_color(self.theme.ink())
            })
            .child(theme::icons::folder_plus().size(px(12.)))
            .child(label)
            .child(chevron)
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ComposerEvent::WorkspaceMenu);
            })),
            "composer-workspace-trigger",
            &self.ui,
        )
        .into_any_element()
    }

    pub(super) fn model_selector(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let label = self.composer_model_label();
        let open = self.state.model_menu_open;
        let (bg, fg) = if !self.state.cloud_ready {
            (
                self.theme.status_attention_bg(),
                self.theme.status_attention(),
            )
        } else if open {
            (self.theme.soft(), self.theme.ink())
        } else {
            (self.theme.card(), self.theme.muted())
        };
        let chevron = if open {
            theme::icons::chevron_up().size(px(12.))
        } else {
            theme::icons::chevron_down().size(px(12.))
        };
        theme::anchor_trigger(
            theme::interactive("composer-model", label.clone(), &self.theme)
                .debug_selector(|| "composer-model-trigger".to_owned())
                .min_h(self.theme.control_height(theme::ControlSize::Small))
                .px(self.theme.space(8.))
                .rounded(self.theme.radius_pill())
                .bg(bg)
                .text_xs()
                .text_color(fg)
                .flex()
                .items_center()
                .gap(px(4.))
                .cursor_pointer()
                .hover(|style| {
                    style.bg(self.theme.soft()).text_color(self.theme.ink())
                })
                .child(label)
                .child(chevron)
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(ComposerEvent::ModelMenu);
                })),
            "composer-model-trigger",
            &self.ui,
        )
    }

    pub(super) fn composer_submit(
        &self,
        running: bool,
        has_draft: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let needs_setup = has_draft && !self.state.cloud_ready;
        let mut row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(self.theme.space(4.));
        let send_size = self.theme.control_height(theme::ControlSize::Small);
        if running {
            let stopping = self.state.stopping;
            let danger_bg = self.theme.danger_bg();
            let danger_fg = self.theme.danger();
            let stop_label = if stopping {
                self.t("chat.status_stopping")
            } else {
                self.t("chat.stop")
            };
            let stop_btn = theme::button(
                "chat-stop",
                stop_label,
                stopping,
                &self.theme,
                cx.listener(|this, _, _, cx| {
                    if !this.state.stopping
                        && !this.host.within_stop_after_send_guard()
                    {
                        cx.emit(ComposerEvent::Stop);
                    }
                }),
            )
            .w(send_size)
            .h(send_size)
            .rounded(self.theme.radius_pill())
            .border_1()
            .border_color(self.theme.control_border())
            .bg(self.theme.soft())
            .text_color(self.theme.ink())
            .flex()
            .items_center()
            .justify_center()
            .when(stopping, |el| el.opacity(0.5))
            .when(!stopping, move |el| {
                el.hover(move |style| {
                    style
                        .bg(danger_bg)
                        .border_color(danger_fg.opacity(0.45))
                        .text_color(danger_fg)
                })
            })
            .child(theme::icons::square().size(px(11.)));
            row = row.child(theme::anchor_trigger(
                stop_btn,
                "composer-stop-trigger",
                &self.ui,
            ));
        }
        if self.state.legacy_standard_session {
            return row;
        }
        let btn_bg = if needs_setup {
            self.theme.status_attention()
        } else {
            self.theme.fill()
        };
        let btn_fg = if needs_setup {
            self.theme.on_ink()
        } else {
            self.theme.on_fill()
        };
        let btn_hover = if needs_setup {
            self.theme.status_attention().opacity(0.88)
        } else {
            self.theme.fill().opacity(0.88)
        };
        let arrow = if self.host.send_launch_epoch() > 0 {
            theme::motion::send_launch(
                ("composer-send-launch", self.host.send_launch_epoch()),
                self.theme.motion_policy(),
                theme::icons::arrow_up().size(px(14.)),
            )
        } else {
            theme::icons::arrow_up().size(px(14.)).into_any_element()
        };
        row.child(
            theme::button(
                "chat-send",
                self.t("studio.send"),
                !has_draft,
                &self.theme,
                cx.listener(|this, _, _, cx| {
                    if !this.state.cloud_ready {
                        cx.emit(ComposerEvent::CloudNotReady);
                        return;
                    }
                    cx.emit(ComposerEvent::Send);
                }),
            )
            .debug_selector(|| "chat-send".to_owned())
            .w(send_size)
            .h(send_size)
            .rounded(self.theme.radius_pill())
            .flex()
            .items_center()
            .justify_center()
            .bg(btn_bg)
            .text_color(btn_fg)
            .when(!has_draft, |el| el.opacity(0.4))
            .when(has_draft, move |el| {
                el.hover(move |style| style.bg(btn_hover))
            })
            .child(arrow),
        )
    }
}
