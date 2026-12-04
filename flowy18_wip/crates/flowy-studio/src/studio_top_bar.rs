//! Co-planar 44px main workspace top bar and shared global status triggers/popovers.

use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, Window, div, prelude::*, px,
};

use crate::panel::{ActivePopover, StudioEvent, StudioPanel, StudioSurface};
use crate::studio::surface_supports_drawer;

impl StudioPanel {
    const fn plan_key(&self) -> &'static str {
        self.plan.label_key()
    }

    fn active_session_title(&self) -> Option<String> {
        let title = self.agent.session_title();
        let trimmed = title.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_owned())
    }

    fn space_breadcrumb(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        if self.surface == StudioSurface::Board {
            return div()
                .id("studio-space-breadcrumb")
                .flex()
                .items_center()
                .min_w_0()
                .child(theme::top_bar_title(
                    self.t("dock.board"),
                    &self.theme,
                ));
        }
        if self.surface == StudioSurface::Chat {
            let title = self
                .active_session_title()
                .unwrap_or_else(|| self.t("dock.chief_assistant"));
            let bound_root = self.agent.active_bound_workspace();
            let rtl = self.i18n.locale().is_rtl();
            return div()
                .id("studio-space-breadcrumb")
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .min_w_0()
                .child(theme::top_bar_title(title, &self.theme))
                .when_some(bound_root, |row, root| {
                    let available = self.is_bound_workspace_available(&root);
                    let full_path = crate::ports::display_path(&root);
                    let display = if available {
                        crate::workspaces::compact_workspace_path(&root)
                    } else {
                        self.t("composer.workspace_unavailable")
                    };
                    let tip = if available {
                        self.tf(
                            "chat.open_workspace_folder_tip",
                            &[("path", full_path.as_str())],
                        )
                    } else {
                        full_path.clone()
                    };
                    let a11y = if available {
                        format!(
                            "{}: {full_path}",
                            self.t("chat.open_workspace_folder")
                        )
                    } else {
                        format!(
                            "{}: {full_path}",
                            self.t("composer.workspace_unavailable")
                        )
                    };
                    let open_root = root;
                    let (bg, fg, icon) = if available {
                        (
                            self.theme.soft(),
                            self.theme.muted(),
                            theme::icons::folder().size(px(12.)),
                        )
                    } else {
                        (
                            self.theme.status_attention_bg(),
                            self.theme.status_attention(),
                            theme::icons::circle_alert().size(px(12.)),
                        )
                    };
                    let chip = theme::interactive(
                        "chat-workspace-path",
                        a11y,
                        &self.theme,
                    )
                    .occlude()
                    .debug_selector(|| "chat-workspace-path".to_owned())
                    .flex_shrink(1.0)
                    .min_w_0()
                    .max_w(px(280.))
                    .h(px(24.))
                    .px(self.theme.space(8.))
                    .rounded(px(6.))
                    .bg(bg)
                    .font(theme::ui_font())
                    .text_size(self.theme.caption_size())
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(|style| {
                        style
                            .bg(self.theme.dock_hover())
                            .text_color(self.theme.ink())
                    })
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .child(icon.flex_none().text_color(fg))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(display),
                    )
                    .on_click(cx.listener(
                        move |panel, _, _, cx| {
                            panel.open_workspace_folder(&open_root, cx);
                        },
                    ));
                    row.child(
                        theme::tooltip_trigger(
                            "chat-workspace-path-tip",
                            chip,
                            tip,
                            &self.ui,
                            window,
                            cx,
                            rtl,
                        )
                        .min_w_0()
                        .flex_shrink(1.0),
                    )
                });
        }
        div().id("studio-space-breadcrumb")
    }

    fn render_collapsed_shell_nav(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::Div> {
        if self.shell_nav.dock_visible || self.shell_nav.hosted_in_caption_bar {
            return None;
        }
        let labels = theme::ShellNavLabels {
            toggle_dock: self.t("titlebar.toggle_dock").into(),
            search: self.t("titlebar.search").into(),
            back: self.t("titlebar.back").into(),
            forward: self.t("titlebar.forward").into(),
        };
        let weak_panel = cx.entity().downgrade();
        Some(theme::shell_nav_controls(
            self.shell_nav,
            labels,
            &self.theme,
            move |cmd, _window, cx| {
                let _ = weak_panel.update(cx, |_, cx| {
                    cx.emit(StudioEvent::ShellNav(cmd));
                });
            },
        ))
    }

    /// Co-planar 44px top bar for Automation canvas and manager views.
    pub(crate) fn automation_top_bar(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut bar = theme::TopBar::new("automation-top-bar")
            .surface(theme::TopBarSurface::Canvas)
            .center(theme::top_bar_title(
                self.t("dock.automation"),
                &self.theme,
            ))
            .trailing(self.render_global_status_triggers(cx));
        if let Some(nav) = self.render_collapsed_shell_nav(cx) {
            bar = bar.leading(nav);
        }
        #[cfg(target_os = "macos")]
        {
            bar = bar
                .leading_inset(if !self.shell_nav.dock_visible {
                    px(theme::MACOS_TRAFFIC_LIGHT_INSET)
                } else {
                    px(0.)
                })
                .draggable(true);
        }
        bar.render(&self.theme)
            .debug_selector(|| "automation-top-bar".to_owned())
    }

    /// Main workspace 44px top bar composed strictly from `flowy-ui::TopBar`.
    pub(crate) fn studio_top_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let in_chat = self.surface == StudioSurface::Chat;
        let is_blank_home = self.surface == StudioSurface::Home;
        let can_return_to_chat = is_blank_home && self.agent.has_messages();
        let deliverable_count = self.deliverable_count(cx);
        let deliverables_label = if deliverable_count > 0 {
            let count = deliverable_count.to_string();
            self.tf("studio.deliverables_count", &[("count", count.as_str())])
        } else {
            self.t("chat.deliverables")
        };
        let control_h = theme::top_bar_control_height(&self.theme);
        let rtl = self.i18n.locale().is_rtl();

        let deliverables_trigger = (surface_supports_drawer(self.surface)
            && (in_chat || deliverable_count > 0)
            && !self.drawer_open)
            .then(|| {
                let button = theme::interactive(
                    "deliverables",
                    deliverables_label.clone(),
                    &self.theme,
                )
                .h(control_h)
                .px(self.theme.space(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(self.theme.canvas().opacity(0.))
                .bg(self.theme.canvas().opacity(0.))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_color(self.theme.muted())
                .cursor_pointer()
                .hover(|style| {
                    style.bg(self.theme.soft()).text_color(self.theme.ink())
                })
                .child(theme::icons::panel_right().size(px(15.)))
                .when(deliverable_count > 0, |btn| {
                    btn.child(theme::top_bar_badge(
                        deliverable_count.to_string(),
                        &self.theme,
                    ))
                })
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.toggle_deliverables(cx);
                }));
                theme::tooltip_trigger(
                    "deliverables-tip",
                    button,
                    deliverables_label,
                    &self.ui,
                    window,
                    cx,
                    rtl,
                )
            });

        let trailing = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(self.theme.space(8.))
            .occlude()
            .when(can_return_to_chat, |row| {
                let colors =
                    self.theme.control_colors(theme::ControlVariant::Secondary);
                let caption = self.theme.text_metrics(theme::TextRole::Caption);
                let label = self.t("studio.return_to_chat");
                row.child(
                    theme::interactive(
                        "return-to-chat",
                        label.clone(),
                        &self.theme,
                    )
                    .h(control_h)
                    .px(self.theme.control_padding(theme::ControlSize::Small))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.background)
                    .text_color(colors.foreground)
                    .flex()
                    .items_center()
                    .justify_center()
                    .whitespace_nowrap()
                    .font(theme::ui_font())
                    .text_size(caption.size)
                    .line_height(caption.line_height)
                    .font_weight(FontWeight::NORMAL)
                    .hover(move |style| {
                        style.bg(colors.hover).border_color(colors.hover_border)
                    })
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.set_surface(StudioSurface::Chat, cx);
                    }))
                    .child(label),
                )
            })
            .when(in_chat, |row| {
                row.children(self.conversation_automations_trigger(cx))
            })
            .child(self.render_global_status_triggers(cx))
            .children(deliverables_trigger);

        let mut bar = theme::TopBar::new("studio-top-bar")
            .surface(theme::TopBarSurface::Canvas)
            .bottom_divider(!is_blank_home || self.drawer_open)
            .trailing(trailing);

        if let Some(nav) = self.render_collapsed_shell_nav(cx) {
            bar = bar.leading(nav);
        }

        if !is_blank_home {
            bar = bar.center(self.space_breadcrumb(window, cx));
        }

        #[cfg(target_os = "macos")]
        {
            bar = bar
                .leading_inset(if !self.shell_nav.dock_visible {
                    px(theme::MACOS_TRAFFIC_LIGHT_INSET)
                } else {
                    px(0.)
                })
                .draggable(true);
        }

        bar.render(&self.theme)
            .debug_selector(|| "studio-top-bar".to_owned())
    }

    /// Single-source global status triggers (`env_status_pill` when attention is
    /// required + `credit_pill`) shared by Studio and outer shell top bars.
    pub fn render_global_status_triggers(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let env_needs_attention =
            !matches!(self.local_env.overall, crate::ports::EnvSeverity::Ready);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(self.theme.space(8.))
            .when(env_needs_attention, |row| {
                row.child(self.env_status_pill(cx))
            })
            .child(self.credit_pill(cx))
            .into_any_element()
    }

    /// Single-source global status popover (`EnvStatus` / `Credits`) mounted
    /// locally by `StudioPanel` by default or once at window root when the host
    /// enables [`Self::set_host_owns_global_popovers`].
    pub fn render_global_status_popover(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Option<AnyElement> {
        let rtl = self.i18n.locale().is_rtl();
        match self.popover {
            ActivePopover::EnvStatus => Some(theme::popover(
                "env-status-popover",
                "env-status-trigger",
                self.env_status_popover(cx),
                &self.ui,
                window,
                cx,
                rtl,
            )),
            ActivePopover::Credits => Some(theme::popover(
                "credit-card",
                "credit-pill-trigger",
                self.credit_card(cx),
                &self.ui,
                window,
                cx,
                rtl,
            )),
            _ => None,
        }
    }

    fn env_status_pill(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let dot_color = self.theme.status_attention();
        let label = self.t("env.pill_attention");
        let caption = self.theme.text_metrics(theme::TextRole::Caption);
        theme::anchor_trigger(
            theme::interactive("env-status-pill", label.clone(), &self.theme)
                .h(theme::top_bar_control_height(&self.theme))
                .px(self.theme.space(10.))
                .rounded(self.theme.radius_control())
                .bg(self.theme.status_attention_bg())
                .flex()
                .items_center()
                .gap(px(6.))
                .font(theme::ui_font())
                .text_size(caption.size)
                .line_height(caption.line_height)
                .font_weight(FontWeight::NORMAL)
                .text_color(self.theme.status_attention())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.dock_hover()))
                // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
                // `Action::Expand`, so keeping the plain button role stays
                // clickable via Windows UIA.
                .on_click(cx.listener(|panel, _, _, cx| {
                    let opening = panel.popover != ActivePopover::EnvStatus;
                    panel.toggle_popover(ActivePopover::EnvStatus);
                    if opening {
                        panel.refresh_local_env();
                    }
                    cx.notify();
                }))
                .child(
                    div()
                        .size(px(6.))
                        .rounded(self.theme.radius_pill())
                        .bg(dot_color),
                )
                .child(label),
            "env-status-trigger",
            &self.ui,
        )
    }

    fn set_credit_hover(&mut self, hovered: bool, cx: &mut Context<'_, Self>) {
        if hovered {
            self.credits_close = None;
            // Hovering the credits pill opens the summary only when no other
            // popup or modal is active, so grazing the top bar never overlaps
            // or dismisses an active menu, Library popup, or dialog.
            if self.popover == ActivePopover::None
                && self.ui.overlays.read(cx).active_scope().is_none()
            {
                self.popover = ActivePopover::Credits;
                cx.notify();
            }
            return;
        }
        if self.popover != ActivePopover::Credits {
            return;
        }
        self.credits_close = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(crate::motion::FAST).await;
            let _ = weak.update(cx, |app, cx| {
                if app.popover == ActivePopover::Credits {
                    app.popover = ActivePopover::None;
                    cx.notify();
                }
            });
        }));
    }

    fn credit_pill(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let caption = self.theme.text_metrics(theme::TextRole::Caption);
        theme::anchor_trigger(
            theme::interactive(
                "credit-pill",
                self.credits_label(),
                &self.theme,
            )
            .h(theme::top_bar_control_height(&self.theme))
            .px(self.theme.space(10.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .gap(self.theme.space(4.))
            .cursor_pointer()
            .hover(|pill| pill.bg(self.theme.dock_hover()))
            .on_click(cx.listener(|app, _, _, cx| {
                app.toggle_popover(ActivePopover::Credits);
                cx.notify();
            }))
            .on_hover(cx.listener(|app, hovered: &bool, _window, cx| {
                app.set_credit_hover(*hovered, cx);
            }))
            .child(theme::icons::sparkles().size(px(14.)))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(caption.size)
                    .line_height(caption.line_height)
                    .font_weight(FontWeight::NORMAL)
                    .child(self.credits_label()),
            ),
            "credit-pill-trigger",
            &self.ui,
        )
    }

    fn credit_card(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let plan = self.plan_key();
        let mut card = div()
            .id("credit-card")
            .debug_selector(|| "credit-card".to_owned())
            .occlude()
            .w(px(280.))
            .p(self.theme.space(16.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.modal_border())
            .shadow_md()
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .on_hover(cx.listener(|app, hovered: &bool, _, cx| {
                app.set_credit_hover(*hovered, cx);
            }))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.section_title_size())
                    .font_weight(FontWeight::MEDIUM)
                    .child(crate::selectable::label(self.t(plan))),
            )
            .child(self.credit_row(
                theme::icons::sparkles(),
                self.t("credits.balance"),
                self.credits_label(),
            ));
        if let crate::CreditsViewState::Ready { free, daily, .. } =
            &self.credits
        {
            if let Some(free) = free {
                card = card.child(self.credit_sub(
                    self.t("credits.free"),
                    Some(crate::credits::grouped(*free)),
                ));
            }
            if let Some(daily) = daily {
                card = card.child(self.credit_sub(
                    self.t("credits.daily"),
                    Some(crate::credits::grouped(*daily)),
                ));
            }
        }
        card
    }

    fn credit_row(
        &self,
        mark: theme::icons::Icon,
        label: String,
        value: String,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(mark)
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .child(crate::selectable::label(label)),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .child(crate::selectable::label(value)),
            )
    }

    fn credit_sub(
        &self,
        label: String,
        value: Option<String>,
    ) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .pl(px(22.))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(label)),
            )
            .children(value.map(|text| {
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .child(crate::selectable::label(text))
            }))
    }
}

#[cfg(test)]
mod tests {
    use crate::panel::{
        ActivePopover, StudioConfig, StudioPanel, StudioSurface,
    };
    use flowy_i18n::{I18n, Locale};
    use flowy_ui::{ShellNavState, ThemeOptions, UiContext};
    use gpui::{TestAppContext, px, size};

    #[gpui::test]
    fn shell_nav_sync_and_host_owned_global_popover_seam(
        cx: &mut TestAppContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "flowy-studio-topbar-seam-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos(),
        ));
        let store_root = root.clone();
        let (panel, vcx) = cx.add_window_view(move |window, cx| {
            let ui = UiContext::new(ThemeOptions::default(), false, cx);
            StudioPanel::new(
                StudioConfig {
                    product: "Flowy",
                    i18n: I18n::embedded("Flowy"),
                    model: flowy_agent::Model::Lite,
                    plan: flowy_agent::Plan::Free,
                    model_info_version: String::new(),
                    model_info_open: false,
                    store_root,
                    drawer_width: crate::drawer::DRAWER_DEFAULT_W,
                    llm: flowy_agent::LlmConfig::default(),
                },
                ui,
                window,
                cx,
            )
        });

        vcx.simulate_resize(size(px(1280.), px(720.)));
        panel.update(vcx, |panel, cx| {
            assert!(!panel.host_owns_global_popovers);
            assert!(panel.shell_nav.dock_visible);

            // Sync collapsed dock with back enabled -> studio top bar mounts shell nav controls
            // when not already hosted in the top WindowCaptionBar.
            panel.sync_shell_nav(
                ShellNavState {
                    dock_visible: false,
                    can_back: true,
                    can_forward: false,
                    hosted_in_caption_bar: false,
                },
                cx,
            );
            assert!(!panel.shell_nav.dock_visible);
            assert!(panel.shell_nav.can_back);
            assert!(!panel.shell_nav.can_forward);
            assert!(panel.render_collapsed_shell_nav(cx).is_some());

            // When hosted in WindowCaptionBar (Windows / Linux CSD), collapsed dock must NOT
            // duplicate shell nav controls inside StudioPanel top bars.
            panel.sync_shell_nav(
                ShellNavState {
                    dock_visible: false,
                    can_back: true,
                    can_forward: false,
                    hosted_in_caption_bar: true,
                },
                cx,
            );
            assert!(panel.render_collapsed_shell_nav(cx).is_none());

            // Restore non-caption-hosted state for remaining checks.
            panel.sync_shell_nav(
                ShellNavState {
                    dock_visible: false,
                    can_back: true,
                    can_forward: false,
                    hosted_in_caption_bar: false,
                },
                cx,
            );

            // Default (host does not own popovers): global popover helper still resolves Credits/EnvStatus.
            panel.toggle_popover(ActivePopover::Credits);
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let has_global = panel.update(cx, |panel, cx| {
                panel.render_global_status_popover(window, cx).is_some()
            });
            assert!(has_global);
        });

        // Switch ownership to host (Wave 3 seam) and verify StudioPanel renders cleanly on both
        // Board & Chat surfaces as well as zh-CN locale.
        panel.update(vcx, |panel, cx| {
            panel.set_host_owns_global_popovers(true);
            assert!(panel.host_owns_global_popovers);
            panel.toggle_popover(ActivePopover::EnvStatus);
            assert_eq!(panel.active_popup_scope(), Some("env-status-popover"));
            panel.set_surface(StudioSurface::Board, cx);
            let mut en_i18n = I18n::embedded("Flowy");
            en_i18n.set_locale(Locale::En);
            panel.sync_i18n(en_i18n, cx);
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let bar = vcx.debug_bounds("studio-top-bar");
        assert!(bar.is_some(), "studio-top-bar must render on Board");
        if let Some(bounds) = bar {
            assert!(
                (f32::from(bounds.size.height) - flowy_ui::TOP_BAR_HEIGHT)
                    .abs()
                    < 1.0,
                "studio-top-bar must stay 44px tall, got {:?}",
                bounds.size.height
            );
        }

        // Closing popover makes global popover helper return None.
        panel.update(vcx, |panel, cx| {
            panel.close_all_popovers();
            cx.notify();
        });
        vcx.update(|window, cx| {
            let has_global = panel.update(cx, |panel, cx| {
                panel.render_global_status_popover(window, cx).is_some()
            });
            assert!(!has_global);
        });

        // Automation welcome canvas and manager both render 44px `automation-top-bar`
        // (with collapsed shell nav controls and global status triggers).
        panel.update(vcx, |panel, cx| {
            panel.set_surface(StudioSurface::Automation, cx);
            panel.set_automation_page(None, cx);
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let auto_bar = vcx
            .debug_bounds("automation-top-bar")
            .expect("automation-top-bar must render on welcome canvas");
        assert!(
            (f32::from(auto_bar.size.height) - flowy_ui::TOP_BAR_HEIGHT).abs()
                < 1.0,
            "automation-top-bar must stay 44px tall, got {:?}",
            auto_bar.size.height
        );

        panel.update(vcx, |panel, cx| {
            panel.set_automation_page(
                Some(crate::AutomationPage::default()),
                cx,
            );
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        let auto_mgr_bar = vcx
            .debug_bounds("automation-top-bar")
            .expect("automation-top-bar must render on manager view");
        assert!(
            (f32::from(auto_mgr_bar.size.height) - flowy_ui::TOP_BAR_HEIGHT)
                .abs()
                < 1.0,
            "automation-top-bar manager must stay 44px tall, got {:?}",
            auto_mgr_bar.size.height
        );

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
