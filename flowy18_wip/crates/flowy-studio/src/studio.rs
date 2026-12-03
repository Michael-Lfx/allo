use flowy_ui as theme;
use gpui::{Context, SharedString, Window, div, prelude::*, px};

use crate::panel::ActivePopover;

impl crate::panel::StudioPanel {
    /// Where a queued receipt belongs, in the user's words.
    pub(crate) fn receipt_owner(
        &self,
        receipt: &flowy_agent::AcceptedMessage,
    ) -> String {
        match receipt.session_hint.as_deref() {
            None => self.t("chat.pending_unassigned"),
            Some(hint)
                if Some(hint) == self.agent.active_session_id().as_deref() =>
            {
                self.t("chat.pending_here")
            }
            Some(hint) => self
                .agent
                .list_sessions()
                .into_iter()
                .find(|session| session.id == hint)
                .map(|session| crate::ports::redact_trace_text(&session.title))
                .filter(|title| !title.trim().is_empty())
                .unwrap_or_else(|| self.t("chat.bg_tasks_other_chats")),
        }
    }

    pub(crate) fn render_notice_banner(
        &self,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        let notice = self.notice?;
        let message = self.t(notice);
        Some(
            div()
                .id("studio-notice")
                .role(gpui::Role::Status)
                .aria_label(message.clone())
                .px(self.theme.space(32.))
                .py(self.theme.space(8.))
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .text_color(self.theme.muted())
                .child(message),
        )
    }

    pub(crate) fn workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let chrome = self.surface != crate::panel::StudioSurface::Automation;
        let mut center_col = div()
            .id("workspace-center")
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col();
        if chrome {
            center_col = center_col
                .child(self.studio_top_bar(window, cx))
                .children(self.render_notice_banner());
        }
        // The drawer sits only beside Home and Chat, never on the Global Visual
        // Board or Automation surfaces.
        let content = match self.surface {
            crate::panel::StudioSurface::Home => {
                self.studio(window, cx).into_any_element()
            }
            crate::panel::StudioSurface::Chat => {
                self.chat_canvas(cx).into_any_element()
            }
            crate::panel::StudioSurface::Board => self.board_canvas(window, cx),
            crate::panel::StudioSurface::Automation => {
                if let Some(page) = &self.automation_page {
                    self.automation_manager(page, cx).into_any_element()
                } else {
                    self.automation_canvas(cx).into_any_element()
                }
            }
        };
        center_col = center_col
            .child(div().flex().flex_1().min_h_0().min_w_0().child(content));

        let drawer = (surface_supports_drawer(self.surface)
            && self.drawer_open)
            .then(|| self.render_drawer(window, cx));

        let mut workspace = div()
            .id("workspace")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(self.theme.canvas())
            .text_color(self.theme.ink())
            .relative()
            .flex()
            .flex_row()
            .child(center_col)
            .children(drawer);

        if chrome && !self.has_board_drawer() {
            let rtl = self.i18n.locale().is_rtl();
            match self.popover {
                ActivePopover::None => {}
                ActivePopover::ModelInfo => {
                    workspace = workspace.child(theme::popover_above(
                        "model-info",
                        "composer-model-trigger",
                        self.model_info(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::ModelMenu => {
                    workspace = workspace.child(theme::popover_above(
                        "model-list",
                        "composer-model-trigger",
                        self.model_menu(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::AddMenu => {
                    workspace = workspace.child(theme::popover_above(
                        "composer-add-menu",
                        "composer-add-trigger",
                        self.composer_add_menu(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::WorkspacePicker => {
                    workspace = workspace.child(theme::popover_above(
                        "composer-workspace-picker",
                        "composer-workspace-trigger",
                        self.workspace_picker_menu(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::EnvStatus | ActivePopover::Credits => {
                    if !self.host_owns_global_popovers
                        && let Some(popover) =
                            self.render_global_status_popover(window, cx)
                    {
                        workspace = workspace.child(popover);
                    }
                }
                ActivePopover::BgTasks => {
                    workspace = workspace.child(theme::popover_above(
                        "bg-tasks-popover",
                        "bg-tasks-trigger",
                        self.router_bg_tasks_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::StopTasks => {
                    workspace = workspace.child(theme::popover_above(
                        "stop-tasks-popover",
                        "composer-stop-trigger",
                        self.composer_stop_tasks_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::Automations => {
                    workspace = workspace.child(theme::popover(
                        "conversation-automations-popover",
                        "conversation-automations-trigger",
                        self.conversation_automations_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::BoardScope => {
                    workspace = workspace.child(theme::popover(
                        "board-scope-menu",
                        "board-scope-trigger",
                        self.board_scope_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::DrawerAddTab => {
                    if surface_supports_drawer(self.surface) && self.drawer_open
                    {
                        workspace = workspace.child(theme::popover(
                            "drawer-add-tab-menu",
                            "drawer-add-tab-trigger",
                            self.drawer_add_tab_menu(cx),
                            &self.ui,
                            window,
                            cx,
                            rtl,
                        ));
                    }
                }
            }
        } else if !chrome
            && !self.has_board_drawer()
            && !self.host_owns_global_popovers
            && matches!(
                self.popover,
                ActivePopover::EnvStatus | ActivePopover::Credits
            )
            && let Some(popover) = self.render_global_status_popover(window, cx)
        {
            workspace = workspace.child(popover);
        }
        if self.drawer_resize.is_some() {
            workspace = workspace.child(flowy_ui::panel_resize_capture(
                cx.listener(|panel, event, _, cx| {
                    panel.update_drawer_resize(event, cx);
                }),
                cx.listener(|panel, _event, _, cx| {
                    panel.finish_drawer_resize(cx);
                }),
            ));
        }
        let weak_panel = cx.entity().downgrade();
        theme::PrepaintBounds::new(workspace, move |bounds, cx| {
            let next_w = f32::from(bounds.size.width);
            if next_w >= 200.0 {
                let _ = weak_panel.update(cx, |panel, cx| {
                    if (panel.workspace_width_px - next_w).abs() > 2.0 {
                        panel.workspace_width_px = next_w;
                        cx.notify();
                    }
                });
            }
        })
    }

    fn model_info(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div()
            .id("model-info")
            .occlude()
            .w(px(320.))
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.modal_border())
            .rounded(self.theme.radius_card())
            .shadow_md()
            .p(self.theme.space(16.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(self.theme.space(8.))
                    .child(theme::icons::sparkles())
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.section_title_size())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .whitespace_normal()
                            .child(self.t("model.title")),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("model.body")),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(self.theme.space(8.))
                    .child(self.model_got_it(cx))
                    .child(self.model_upgrade(cx)),
            )
    }

    fn model_got_it(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("model-got-it", self.t("model.got_it"))
            .variant(theme::ControlVariant::Secondary)
            .size(theme::ControlSize::Small)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.dismiss_model_info(cx);
                }),
            )
    }

    fn model_upgrade(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("model-upgrade-now", self.t("model.upgrade"))
            .variant(theme::ControlVariant::Primary)
            .size(theme::ControlSize::Small)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.dismiss_model_info(cx);
                    app.note("notice.upgrade_later", cx);
                }),
            )
    }

    fn model_menu(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let outer = theme::menu(
            "model-list-content",
            self.t("model.menu_title"),
            &self.theme,
            &self.ui,
            cx,
        )
        .occlude()
        .w(px(400.))
        .p_0()
        .overflow_hidden();

        let pad = self.theme.space(8.);
        let gap = self.theme.space(4.);
        let mut menu = theme::scroll_area("model-menu-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_model_menu"))
            .debug_selector(|| "model-menu-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(420.))
            .scrollbar_inset(px(6.))
            .viewport_style(move |s| s.p(pad).flex().flex_col().gap(gap));
        for row in &self.tiers {
            let tier = row.tier;
            let selected = row.selected;
            let locked = row.locked || row.unavailable;
            let pro_badge = row.pro_badge;
            let unavailable = row.unavailable;
            // Labels live in the panel's i18n, so `sync_i18n` refreshes the
            // menu immediately after a locale switch.
            let label = self.t(tier.name_key());
            let detail = if unavailable {
                self.t("model.unavailable")
            } else {
                self.t(tier.detail_key())
            };
            let title = div()
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if locked {
                            self.theme.muted()
                        } else {
                            self.theme.ink()
                        })
                        .child(label.clone()),
                )
                .when(pro_badge, |title| {
                    title.child(
                        div()
                            .px(self.theme.space(6.))
                            .py(px(1.))
                            .rounded(self.theme.radius_pill())
                            .bg(self.theme.soft())
                            .font(theme::ui_font())
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .child(self.t("model.pro")),
                    )
                });
            let title_row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(title)
                .when(selected, |row| row.child(theme::icons::check()));
            let row_id = SharedString::from(format!("tier-{}", tier_key(tier)));
            menu = menu.child(
                // Omit `Role::MenuItemRadio` and `.aria_selected(...)`: in
                // accesskit_consumer 0.38, `is_invocable()` requires
                // `is_selected().is_none()`, so setting either strips Windows
                // UIA `InvokePattern` on `Role::Button`.
                theme::interactive(row_id, label, &self.theme)
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .when(!locked, |row| {
                        row.cursor_pointer()
                            .hover(|row| row.bg(self.theme.soft()))
                    })
                    .child(title_row)
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.helper_size())
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(detail),
                    )
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        if panel.agent.turn_status().is_busy() {
                            return;
                        }
                        cx.emit(crate::panel::StudioEvent::TierSelected(tier));
                        panel.close_all_popovers();
                        cx.notify();
                    })),
            );
        }
        // The embedded font has no "↻" glyph, so draw the refresh icon as an
        // SVG instead of relying on a Unicode character.
        menu = menu.child(theme::h_divider(&self.theme)).child(
            theme::menu_item(
                "refresh-cloud-models",
                self.t("model.refresh"),
                self.catalog_loading,
                &self.theme,
                cx.listener(|_, _, _, cx| {
                    cx.emit(crate::panel::StudioEvent::RefreshModels);
                }),
            )
            .w_full()
            .px(self.theme.space(12.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .font(theme::ui_font())
            .text_size(self.theme.helper_size())
            .text_color(self.theme.muted())
            .flex()
            .items_center()
            .gap(self.theme.space(6.))
            .child(
                theme::icons::refresh_cw()
                    .size(px(12.))
                    .text_color(self.theme.muted()),
            ),
        );
        outer.child(menu)
    }

    fn dismiss_model_info(&mut self, cx: &mut Context<'_, Self>) {
        self.model_info_version = env!("CARGO_PKG_VERSION").to_string();
        self.emit_model(cx);
        self.close_all_popovers();
        cx.notify();
    }
}

pub(crate) const fn surface_supports_drawer(
    surface: crate::panel::StudioSurface,
) -> bool {
    matches!(
        surface,
        crate::panel::StudioSurface::Home | crate::panel::StudioSurface::Chat
    )
}

const fn tier_key(tier: flowy_agent::Model) -> &'static str {
    match tier {
        flowy_agent::Model::Max => "max",
        flowy_agent::Model::Standard => "standard",
        flowy_agent::Model::Lite => "lite",
        flowy_agent::Model::Flex => "flex",
    }
}

#[cfg(test)]
mod tests {
    use super::surface_supports_drawer;
    use crate::panel::StudioSurface;

    #[test]
    fn drawer_only_renders_on_home_and_chat_surfaces() {
        assert!(surface_supports_drawer(StudioSurface::Home));
        assert!(surface_supports_drawer(StudioSurface::Chat));
        assert!(!surface_supports_drawer(StudioSurface::Board));
        assert!(!surface_supports_drawer(StudioSurface::Automation));
    }
}
