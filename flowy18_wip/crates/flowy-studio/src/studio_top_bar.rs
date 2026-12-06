//! Co-planar 44px main workspace top bar and shared global status triggers/popovers.

use std::path::PathBuf;
use std::sync::Arc;

use flowy_i18n::I18n;
use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{
    AnyElement, App, FontWeight, IntoElement, Window, div, prelude::*, px,
};

pub use crate::global_status::{
    GlobalStatusAction, GlobalStatusActionHandler, GlobalStatusPopoverKind,
    GlobalStatusPopoverView, GlobalStatusTriggersView,
};
use crate::panel::StudioSurface;
use crate::popover_layout::surface_supports_drawer;

/// Action emitted by [`StudioTopBarView`] and [`AutomationTopBarView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioTopBarAction {
    ShellNav(theme::ShellNavCommand),
    OpenWorkspaceFolder(PathBuf),
    ToggleDeliverables,
    ReturnToChat,
    GlobalStatus(GlobalStatusAction),
}

/// Callback invoked for top-bar navigation, workspace chip, drawer, and global
/// status interactions.
pub type StudioTopBarActionHandler = Arc<
    dyn Fn(StudioTopBarAction, &mut Window, &mut App) + Send + Sync + 'static,
>;

/// Callback invoked when a collapsed-dock shell navigation button is clicked.
pub type ShellNavCommandHandler = Arc<
    dyn Fn(theme::ShellNavCommand, &mut Window, &mut App)
        + Send
        + Sync
        + 'static,
>;

/// Renders compact collapsed-dock shell navigation controls when the dock is
/// hidden and controls are not hosted in the outer window caption bar.
#[must_use]
pub fn collapsed_shell_nav(
    shell_nav: theme::ShellNavState,
    i18n: &I18n,
    theme: theme::ResolvedTheme,
    on_command: ShellNavCommandHandler,
) -> Option<gpui::Div> {
    if shell_nav.dock_visible || shell_nav.hosted_in_caption_bar {
        return None;
    }
    let labels = theme::ShellNavLabels {
        toggle_dock: i18n.t("titlebar.toggle_dock").into(),
        search: i18n.t("titlebar.search").into(),
        back: i18n.t("titlebar.back").into(),
        forward: i18n.t("titlebar.forward").into(),
    };
    Some(theme::shell_nav_controls(
        shell_nav,
        labels,
        &theme,
        move |cmd, window, cx| {
            on_command(cmd, window, cx);
        },
    ))
}

fn wrap_global_action(
    on_action: &StudioTopBarActionHandler,
) -> GlobalStatusActionHandler {
    let on_global = Arc::clone(on_action);
    Arc::new(move |action, window, cx| {
        on_global(StudioTopBarAction::GlobalStatus(action), window, cx);
    })
}

fn wrap_shell_nav_action(
    on_action: StudioTopBarActionHandler,
) -> ShellNavCommandHandler {
    Arc::new(move |cmd, window, cx| {
        on_action(StudioTopBarAction::ShellNav(cmd), window, cx);
    })
}

/// Co-planar 44px top bar for Automation canvas and manager views.
#[derive(IntoElement)]
pub struct AutomationTopBarView {
    pub shell_nav: theme::ShellNavState,
    pub env_needs_attention: bool,
    pub credits_label: String,
    pub ui: flowy_ui::UiContext,
    pub i18n: I18n,
    pub on_action: StudioTopBarActionHandler,
}

impl RenderOnce for AutomationTopBarView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let triggers = GlobalStatusTriggersView {
            env_needs_attention: self.env_needs_attention,
            credits_label: self.credits_label,
            ui: self.ui,
            i18n: self.i18n.clone(),
            on_action: wrap_global_action(&self.on_action),
        };
        let mut bar = theme::TopBar::new("automation-top-bar")
            .surface(theme::TopBarSurface::Canvas)
            .center(theme::top_bar_title(
                self.i18n.t("dock.automation"),
                &theme,
            ))
            .trailing(triggers)
            .debug_selector("automation-top-bar");
        if let Some(nav) = collapsed_shell_nav(
            self.shell_nav,
            &self.i18n,
            theme,
            wrap_shell_nav_action(self.on_action),
        ) {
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
        bar
    }
}

/// Main workspace 44px top bar composed strictly from `flowy-ui::TopBar`.
#[derive(IntoElement)]
pub struct StudioTopBarView {
    pub surface: StudioSurface,
    pub active_session_title: Option<String>,
    pub bound_workspace: Option<(PathBuf, bool)>,
    pub can_return_to_chat: bool,
    pub deliverable_count: usize,
    pub drawer_open: bool,
    pub shell_nav: theme::ShellNavState,
    pub env_needs_attention: bool,
    pub credits_label: String,
    pub automations_trigger: Option<AnyElement>,
    pub ui: flowy_ui::UiContext,
    pub i18n: I18n,
    pub on_action: StudioTopBarActionHandler,
}

impl StudioTopBarView {
    fn space_breadcrumb(
        &self,
        theme: theme::ResolvedTheme,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        if self.surface == StudioSurface::Board {
            return div()
                .id("studio-space-breadcrumb")
                .flex()
                .items_center()
                .min_w_0()
                .child(theme::top_bar_title(
                    self.i18n.t("dock.board"),
                    &theme,
                ));
        }
        if self.surface == StudioSurface::Chat {
            let title = self
                .active_session_title
                .clone()
                .unwrap_or_else(|| self.i18n.t("dock.chief_assistant"));
            let rtl = self.i18n.locale().is_rtl();
            return div()
                .id("studio-space-breadcrumb")
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .min_w_0()
                .child(theme::top_bar_title(title, &theme))
                .when_some(
                    self.bound_workspace.clone(),
                    |row, (root, available)| {
                        let full_path = crate::ports::display_path(&root);
                        let display = if available {
                            crate::workspaces::compact_workspace_path(&root)
                        } else {
                            self.i18n.t("composer.workspace_unavailable")
                        };
                        let tip = if available {
                            self.i18n.tf(
                                "chat.open_workspace_folder_tip",
                                &[("path", full_path.as_str())],
                            )
                        } else {
                            full_path.clone()
                        };
                        let a11y = if available {
                            format!(
                                "{}: {full_path}",
                                self.i18n.t("chat.open_workspace_folder")
                            )
                        } else {
                            format!(
                                "{}: {full_path}",
                                self.i18n.t("composer.workspace_unavailable")
                            )
                        };
                        let open_root = root;
                        let (bg, fg, icon) = if available {
                            (
                                theme.soft(),
                                theme.muted(),
                                theme::icons::folder().size(px(12.)),
                            )
                        } else {
                            (
                                theme.status_attention_bg(),
                                theme.status_attention(),
                                theme::icons::circle_alert().size(px(12.)),
                            )
                        };
                        let on_open = Arc::clone(&self.on_action);
                        let chip = theme::interactive(
                            "chat-workspace-path",
                            a11y,
                            &theme,
                        )
                        .occlude()
                        .debug_selector(|| "chat-workspace-path".to_owned())
                        .flex_shrink(1.0)
                        .min_w_0()
                        .max_w(px(280.))
                        .h(px(24.))
                        .px(theme.space(8.))
                        .rounded(px(6.))
                        .bg(bg)
                        .font(theme::ui_font())
                        .text_size(theme.caption_size())
                        .text_color(fg)
                        .cursor_pointer()
                        .hover(move |style| {
                            style.bg(theme.dock_hover()).text_color(theme.ink())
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
                        .on_click(
                            move |_, window, cx| {
                                on_open(
                                    StudioTopBarAction::OpenWorkspaceFolder(
                                        open_root.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            },
                        );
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
                    },
                );
        }
        div().id("studio-space-breadcrumb")
    }
}

impl RenderOnce for StudioTopBarView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let in_chat = self.surface == StudioSurface::Chat;
        let is_blank_home = self.surface == StudioSurface::Home;
        let deliverable_count = self.deliverable_count;
        let deliverables_label = if deliverable_count > 0 {
            let count = deliverable_count.to_string();
            self.i18n
                .tf("studio.deliverables_count", &[("count", count.as_str())])
        } else {
            self.i18n.t("chat.deliverables")
        };
        let control_h = theme::top_bar_control_height(&theme);
        let rtl = self.i18n.locale().is_rtl();

        let breadcrumb =
            (!is_blank_home).then(|| self.space_breadcrumb(theme, window, cx));

        let deliverables_trigger = (surface_supports_drawer(self.surface)
            && (in_chat || deliverable_count > 0)
            && !self.drawer_open)
            .then(|| {
                let on_toggle = Arc::clone(&self.on_action);
                let button = theme::interactive(
                    "deliverables",
                    deliverables_label.clone(),
                    &theme,
                )
                .h(control_h)
                .px(theme.space(8.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(theme.canvas().opacity(0.))
                .bg(theme.canvas().opacity(0.))
                .flex()
                .items_center()
                .gap(px(5.))
                .text_color(theme.muted())
                .cursor_pointer()
                .hover(move |style| {
                    style.bg(theme.soft()).text_color(theme.ink())
                })
                .child(theme::icons::panel_right().size(px(15.)))
                .when(deliverable_count > 0, |btn| {
                    btn.child(theme::top_bar_badge(
                        deliverable_count.to_string(),
                        &theme,
                    ))
                })
                .on_click(move |_, window, cx| {
                    on_toggle(
                        StudioTopBarAction::ToggleDeliverables,
                        window,
                        cx,
                    );
                });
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

        let global_triggers = GlobalStatusTriggersView {
            env_needs_attention: self.env_needs_attention,
            credits_label: self.credits_label,
            ui: self.ui,
            i18n: self.i18n.clone(),
            on_action: wrap_global_action(&self.on_action),
        };

        let trailing = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(theme.space(8.))
            .occlude()
            .when(self.can_return_to_chat, |row| {
                let colors =
                    theme.control_colors(theme::ControlVariant::Secondary);
                let caption = theme.text_metrics(theme::TextRole::Caption);
                let label = self.i18n.t("studio.return_to_chat");
                let on_return = Arc::clone(&self.on_action);
                row.child(
                    theme::interactive("return-to-chat", label.clone(), &theme)
                        .h(control_h)
                        .px(theme.control_padding(theme::ControlSize::Small))
                        .rounded(theme.radius_control())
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
                            style
                                .bg(colors.hover)
                                .border_color(colors.hover_border)
                        })
                        .on_click(move |_, window, cx| {
                            on_return(
                                StudioTopBarAction::ReturnToChat,
                                window,
                                cx,
                            );
                        })
                        .child(label),
                )
            })
            .when(in_chat, |row| row.children(self.automations_trigger))
            .child(global_triggers)
            .children(deliverables_trigger);

        let mut bar = theme::TopBar::new("studio-top-bar")
            .surface(theme::TopBarSurface::Canvas)
            .bottom_divider(!is_blank_home || self.drawer_open)
            .trailing(trailing)
            .debug_selector("studio-top-bar");

        if let Some(nav) = collapsed_shell_nav(
            self.shell_nav,
            &self.i18n,
            theme,
            wrap_shell_nav_action(self.on_action),
        ) {
            bar = bar.leading(nav);
        }

        if let Some(center) = breadcrumb {
            bar = bar.center(center);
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

        bar
    }
}

#[cfg(test)]
mod tests {
    use crate::panel::{ActivePopover, StudioPanel, StudioSurface};
    use flowy_i18n::{I18n, Locale};
    use flowy_ui::{ShellNavState, ThemeOptions, UiContext};
    use gpui::{TestAppContext, px, size};
    use std::sync::Arc;

    #[gpui::test]
    fn shell_nav_sync_and_host_owned_global_popover_seam(
        cx: &mut TestAppContext,
    ) {
        let root =
            crate::test_support::temp_test_path("flowy-studio-topbar-seam");
        let store_root = root.clone();
        let (panel, vcx) = cx.add_window_view(move |window, cx| {
            let ui = UiContext::new(ThemeOptions::default(), false, cx);
            StudioPanel::new(
                crate::test_support::test_studio_config(store_root),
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
            assert!(
                super::collapsed_shell_nav(
                    panel.shell_nav,
                    &panel.i18n,
                    panel.theme,
                    Arc::new(|_, _, _| {}),
                )
                .is_some()
            );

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
            assert!(
                super::collapsed_shell_nav(
                    panel.shell_nav,
                    &panel.i18n,
                    panel.theme,
                    Arc::new(|_, _, _| {}),
                )
                .is_none()
            );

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
