//! Composer bottom toolbar triggers: `+` menu trigger, workspace picker
//! pill/trigger, model selector pill, and stop/send button.

use std::f32::consts::FRAC_PI_4;

use flowy_i18n::I18n;
use flowy_studio_ports::ContextAccuracy;
use flowy_studio_ports::context_report::{
    format_tokens_with_accuracy, format_window_k,
};
use flowy_ui as theme;
use gpui::{
    AnimationExt, AnyElement, Context, FontWeight, SharedString,
    SpringAnimation, Transformation, Window, div, prelude::*, px, radians,
};

use crate::state::{ComposerEvent, ComposerSurfaceMode, ContextRingSnapshot};
use crate::view::ComposerView;

pub fn format_context_ring_tooltip(
    snapshot: ContextRingSnapshot,
    i18n: &I18n,
) -> String {
    let accuracy_label = match snapshot.accuracy {
        ContextAccuracy::Estimated => i18n.t("diag.ctx_estimated"),
        ContextAccuracy::ProviderReported => i18n.t("diag.ctx_reported"),
    };
    format!(
        "{} \u{00b7} {} / {} ({}%) \u{00b7} {accuracy_label}",
        i18n.t("diag.hub_ctx_label"),
        format_tokens_with_accuracy(snapshot.used_tokens, snapshot.accuracy),
        format_window_k(snapshot.window_tokens),
        snapshot.usage_pct,
    )
}

impl ComposerView {
    pub(crate) fn composer_model_label(&self) -> String {
        if self.state.model_label.is_empty() {
            self.t(self.state.model.name_key())
        } else {
            self.state.model_label.to_string()
        }
    }

    pub(crate) fn add_menu_trigger(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let side = self.theme.control_height(theme::ControlSize::Small);
        let open = self.state.add_menu_open;
        let plus_icon =
            if flowy_ui::motion::travel_scale(self.theme.motion_policy()) > 0.0
            {
                let target = if open { FRAC_PI_4 } else { 0.0_f32 };
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .with_spring(
                        "composer-add-spin",
                        SpringAnimation::new(flowy_ui::motion::spring_snappy())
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

    pub(crate) fn workspace_picker_trigger(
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

    pub(crate) fn memory_picker_trigger(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let open = self.state.memory_picker_open;
        let selected_count = self.host.memory_preview().len();
        let base_label = self.t("memory.pick_button");
        let label = if selected_count > 0 {
            format!(
                "{base_label} ({selected_count}/{})",
                flowy_memory::MAX_DIALOGUE_PREVIEW_ITEMS
            )
        } else {
            base_label
        };
        let (border, bg, fg) = if open || selected_count > 0 {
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
                "composer-memory-trigger-btn",
                label.clone(),
                &self.theme,
            )
            .debug_selector(|| "composer-memory-trigger".to_owned())
            .min_h(self.theme.control_height(theme::ControlSize::Small))
            .px(self.theme.space(8.))
            .rounded(self.theme.radius_control())
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_xs()
            .text_color(fg)
            .flex()
            .items_center()
            .gap(px(5.))
            .whitespace_nowrap()
            .cursor_pointer()
            .hover(move |style| {
                style
                    .bg(self.theme.soft())
                    .border_color(hover_border)
                    .text_color(self.theme.ink())
            })
            .child(theme::icons::file_text().size(px(12.)))
            .child(label)
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ComposerEvent::MemoryPicker);
            })),
            "composer-memory-trigger",
            &self.ui,
        )
    }

    pub(crate) fn permission_selector(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<impl IntoElement> {
        if self.state.surface_mode != ComposerSurfaceMode::ActiveChat
            || self.state.active_session_id.is_none()
        {
            return None;
        }
        let full_access = self.state.effective_permission_mode.is_full_access();
        let label = if full_access {
            self.t("chat.full_access")
        } else {
            self.t("permission.smart_approval_recommended")
        };
        let open = self.state.permission_menu_open;
        let (bg, fg) = if full_access {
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
        Some(theme::anchor_trigger(
            theme::interactive(
                "composer-permission",
                label.clone(),
                &self.theme,
            )
            .debug_selector(|| "composer-permission-trigger".to_owned())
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
            .child(theme::icons::shield_check().size(px(12.)))
            .child(label)
            .child(chevron)
            .on_click(cx.listener(|_, _, _, cx| {
                cx.emit(ComposerEvent::PermissionMenu);
            })),
            "composer-permission-trigger",
            &self.ui,
        ))
    }

    pub(crate) fn model_selector(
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

    pub(crate) fn vision_unsupported_indicator(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let should_show = !self.state.legacy_standard_session
            && !self.state.model.is_cloud()
            && !self.state.active_model_supports_vision
            && self.host.attachment_tray().has_vision_image();
        if !should_show {
            return None;
        }
        let side = self.theme.control_height(theme::ControlSize::Small);
        let tip = self.t("composer.vision_unsupported_tip");
        let fg = self.theme.status_attention();
        let bg = self.theme.status_attention_bg();
        let hover_bg = fg.opacity(if self.theme.dark { 0.22 } else { 0.18 });
        let trigger = theme::interactive(
            "composer-vision-unsupported",
            tip.clone(),
            &self.theme,
        )
        .debug_selector(|| "composer-vision-unsupported".to_owned())
        .w(side)
        .h(side)
        .rounded(self.theme.radius_pill())
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |style| style.bg(hover_bg))
        .child(theme::icons::eye_off().size(px(14.)).text_color(fg))
        .on_click(cx.listener(|_, _, _, cx| {
            cx.emit(ComposerEvent::ModelMenu);
        }));
        Some(
            theme::tooltip_trigger(
                "composer-vision-unsupported-tip",
                trigger,
                tip,
                &self.ui,
                window,
                cx,
                self.i18n.locale().is_rtl(),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn context_ring_trigger(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        if self.state.surface_mode != ComposerSurfaceMode::ActiveChat {
            return None;
        }
        let snapshot = self.state.context_ring?;
        let side = self.theme.control_height(theme::ControlSize::Small);
        let tip = format_context_ring_tooltip(snapshot, &self.i18n);
        let ring = theme::ProgressRing::new(
            16.0,
            2.0,
            snapshot.fill_fraction(),
            self.theme.control_border(),
            snapshot.ring_color(self.theme),
        );
        let trigger = theme::interactive(
            "composer-context-ring",
            self.t("composer.context_ring_label"),
            &self.theme,
        )
        .debug_selector(|| "composer-context-ring".to_owned())
        .w(side)
        .h(side)
        .rounded(self.theme.radius_pill())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .child(ring)
        .on_click(cx.listener(|_, _, _, cx| {
            cx.emit(ComposerEvent::OpenContextDiagnostics);
        }));
        Some(
            theme::tooltip_trigger(
                "composer-context-ring-tip",
                trigger,
                tip,
                &self.ui,
                window,
                cx,
                self.i18n.locale().is_rtl(),
            )
            .into_any_element(),
        )
    }

    pub(crate) fn composer_submit(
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
            flowy_ui::motion::send_launch(
                ("composer-send-launch", self.host.send_launch_epoch()),
                self.theme.motion_policy(),
                theme::icons::arrow_up().size(px(14.)),
            )
        } else {
            theme::icons::arrow_up().size(px(14.)).into_any_element()
        };
        let has_memory_preview = !self.host.memory_preview().is_empty();
        let send_label = if has_memory_preview {
            self.t("memory.send_message_only")
        } else {
            self.t("studio.send")
        };
        let mut send_btn = theme::button(
            "chat-send",
            send_label.clone(),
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
        .h(send_size)
        .flex()
        .items_center()
        .justify_center()
        .bg(btn_bg)
        .text_color(btn_fg)
        .when(!has_draft, |el| el.opacity(0.4))
        .when(has_draft, move |el| {
            el.hover(move |style| style.bg(btn_hover))
        });
        send_btn = if has_memory_preview {
            send_btn
                .px(self.theme.space(10.))
                .rounded(self.theme.radius_control())
                .gap(px(5.))
                .whitespace_nowrap()
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .child(send_label)
                .child(arrow)
        } else {
            send_btn
                .w(send_size)
                .rounded(self.theme.radius_pill())
                .child(arrow)
        };
        row.child(send_btn)
    }
}
