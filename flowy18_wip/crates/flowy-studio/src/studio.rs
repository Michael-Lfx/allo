use flowy_ui as theme;
use flowy_ui::prelude::*;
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
                .child(crate::selectable::label(message)),
        )
    }

    pub(crate) fn studio_shell(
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
                self.home_stage(window, cx).into_any_element()
            }
            crate::panel::StudioSurface::Chat => {
                self.chat_canvas(cx).into_any_element()
            }
            crate::panel::StudioSurface::Board => {
                self.board.clone().into_any_element()
            }
            crate::panel::StudioSurface::Automation => {
                if let Some(page) = &self.automation_page {
                    self.automation_page_view(page, cx).into_any_element()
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
                    let max_h = self.composer_popover_max_height(
                        "composer-model-trigger",
                        320.0,
                        cx,
                    );
                    let menu = self.model_menu(max_h, cx);
                    workspace =
                        workspace.child(self.composer_trigger_popover_above(
                            "model-list",
                            "composer-model-trigger",
                            320.0,
                            menu,
                            rtl,
                            cx,
                        ));
                }
                ActivePopover::AddMenu => {
                    let max_h = self.composer_popover_max_height(
                        "composer-add-trigger",
                        320.0,
                        cx,
                    );
                    let mounted_skill_ids =
                        self.composer.read(cx).mounted_skill_ids(cx);
                    let panel_handle = cx.entity().downgrade();
                    let on_action: flowy_composer::AddMenuActionHandler =
                        std::sync::Arc::new(move |action, window, cx| {
                            let _ = panel_handle.update(cx, |panel, cx| match action
                        {
                            flowy_composer::AddMenuAction::PickLocalFiles => {
                                panel.close_all_popovers();
                                panel.pick_composer_local_files(cx);
                            }
                            flowy_composer::AddMenuAction::OpenMentionContext => {
                                panel.open_composer_mention_trigger(window, cx);
                            }
                            flowy_composer::AddMenuAction::OpenSkillsPage => {
                                panel.add_menu_page =
                                    crate::panel::AddMenuPage::Skills;
                                cx.notify();
                            }
                            flowy_composer::AddMenuAction::BackToRoot => {
                                panel.add_menu_page =
                                    crate::panel::AddMenuPage::Root;
                                cx.notify();
                            }
                            flowy_composer::AddMenuAction::MountSkill(
                                skill_ref,
                            ) => {
                                panel.mount_composer_skill(
                                    skill_ref, window, cx,
                                );
                                cx.notify();
                            }
                            flowy_composer::AddMenuAction::ToggleSemanticVerify => {
                                panel.toggle_semantic_verify(cx);
                            }
                        });
                        });
                    let menu = flowy_composer::AddMenuPopover::new(
                        self.add_menu_page,
                        max_h,
                        self.i18n.clone(),
                        self.installed_skills.clone(),
                        mounted_skill_ids,
                        self.agent.semantic_verify_enabled(),
                        on_action,
                    );
                    workspace =
                        workspace.child(self.composer_trigger_popover_above(
                            "composer-add-menu",
                            "composer-add-trigger",
                            320.0,
                            menu,
                            rtl,
                            cx,
                        ));
                }
                ActivePopover::WorkspacePicker => {
                    let max_h = self.composer_popover_max_height(
                        "composer-workspace-trigger",
                        300.0,
                        cx,
                    );
                    let menu = self.workspace_picker_menu(max_h, cx);
                    workspace =
                        workspace.child(self.composer_trigger_popover_above(
                            "composer-workspace-picker",
                            "composer-workspace-trigger",
                            300.0,
                            menu,
                            rtl,
                            cx,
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
                    let scope_popover = self.board.update(cx, |board, cx| {
                        board.render_scope_popover(cx).into_any_element()
                    });
                    workspace = workspace.child(theme::popover(
                        "board-scope-menu",
                        "board-scope-trigger",
                        scope_popover,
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
                ActivePopover::DrawerDiagCopy => {
                    if surface_supports_drawer(self.surface) && self.drawer_open
                    {
                        workspace = workspace.child(theme::popover(
                            "drawer-diag-copy-menu",
                            "drawer-diag-copy-trigger",
                            self.drawer_diag_copy_menu(cx),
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
            let next_h = f32::from(bounds.size.height);
            if next_w >= 200.0 || next_h >= 120.0 {
                let _ = weak_panel.update(cx, |panel, cx| {
                    let width_changed = next_w >= 200.0
                        && (panel.workspace_width_px - next_w).abs() > 2.0;
                    if width_changed {
                        panel.workspace_width_px = next_w;
                        panel.drawer_width_spring_epoch =
                            panel.drawer_width_spring_epoch.wrapping_add(1);
                    }
                    let height_changed = next_h >= 120.0
                        && (panel.workspace_height_px - next_h).abs() > 2.0;
                    if height_changed {
                        panel.workspace_height_px = next_h;
                    }
                    if width_changed || height_changed {
                        cx.notify();
                    }
                });
            }
        })
    }

    /// Anchors composer toolbar popovers (`+`, workspace picker, model menu)
    /// tightly `6px` directly above their own trigger icon buttons with compact
    /// max height so they never float high above the composer card or clip at
    /// the top edge.
    fn popover_above_metrics(
        &self,
        bounds: gpui::Bounds<gpui::Pixels>,
        max_height_px: f32,
    ) -> (bool, f32) {
        const ICON_GAP: f32 = 6.0;
        const EDGE_MARGIN: f32 = 8.0;
        let space_above =
            (f32::from(bounds.top()) - EDGE_MARGIN - ICON_GAP).max(0.0);
        let space_below = if self.workspace_height_px > 120.0 {
            (self.workspace_height_px
                - f32::from(bounds.bottom())
                - EDGE_MARGIN
                - ICON_GAP)
                .max(0.0)
        } else {
            max_height_px
        };
        let open_above = space_above >= 160.0 || space_above >= space_below;
        let max_h = if open_above {
            space_above.min(max_height_px).max(48.0)
        } else {
            space_below.min(max_height_px).max(48.0)
        };
        (open_above, max_h)
    }

    fn composer_popover_max_height(
        &self,
        anchor_id: &str,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> f32 {
        self.ui
            .overlays
            .read(cx)
            .anchor_bounds(anchor_id)
            .map_or(max_height_px, |bounds| {
                self.popover_above_metrics(bounds, max_height_px).1
            })
    }

    fn composer_trigger_popover_above(
        &self,
        id: &'static str,
        anchor_id: &'static str,
        max_height_px: f32,
        content: impl IntoElement,
        rtl: bool,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        const ICON_GAP: f32 = 6.0;
        const EDGE_MARGIN: f32 = 8.0;
        let host = self.ui.overlays.read(cx);
        let anchor_missing = (self.popover == ActivePopover::WorkspacePicker
            && self.surface != crate::panel::StudioSurface::Home)
            || host.anchor_bounds(anchor_id).is_none();
        if anchor_missing {
            let overlay_host = self.ui.overlays.downgrade();
            let scope = SharedString::from(id);
            return theme::PrepaintBounds::new(div().id(id), move |_, cx| {
                let _ = overlay_host.update(cx, |_, cx| {
                    cx.emit(theme::OverlayEvent::CloseRequested {
                        scope: scope.clone(),
                        reason: theme::CloseReason::AnchorRemoved,
                    });
                });
            })
            .into_any_element();
        }
        let Some(bounds) = host.anchor_bounds(anchor_id) else {
            return div().id(id).into_any_element();
        };
        let focus = host.popup_focus();
        let (open_above, max_h) =
            self.popover_above_metrics(bounds, max_height_px);
        let position = if open_above {
            if rtl {
                gpui::point(bounds.right(), bounds.top())
            } else {
                gpui::point(bounds.left(), bounds.top())
            }
        } else if rtl {
            gpui::point(bounds.right(), bounds.bottom())
        } else {
            gpui::point(bounds.left(), bounds.bottom())
        };
        let anchor = if open_above && rtl {
            gpui::Anchor::BottomRight
        } else if open_above {
            gpui::Anchor::BottomLeft
        } else if rtl {
            gpui::Anchor::TopRight
        } else {
            gpui::Anchor::TopLeft
        };
        let offset = gpui::point(
            px(0.),
            if open_above {
                px(-ICON_GAP)
            } else {
                px(ICON_GAP)
            },
        );
        let outside_host = self.ui.overlays.downgrade();
        let outside_scope = SharedString::from(id);
        let mut panel = div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .key_context("FlowyPopover")
            .occlude()
            .max_h(px(max_h))
            .when_some(focus, |panel, focus| {
                panel.track_focus(&focus).tab_stop(true)
            })
            .on_mouse_down_out(move |event, _, cx| {
                if bounds.contains(&event.position) {
                    return;
                }
                let _ = outside_host.update(cx, |_, cx| {
                    cx.emit(theme::OverlayEvent::CloseRequested {
                        scope: outside_scope.clone(),
                        reason: theme::CloseReason::Outside,
                    });
                });
                cx.stop_propagation();
            })
            .child(content);
        let travel_y = if open_above { 6.0_f32 } else { -6.0_f32 };
        let animated =
            if crate::motion::travel_scale(self.theme.motion_policy()) > 0.0 {
                gpui::AnimationExt::with_spring(
                    panel,
                    SharedString::from(format!("{id}-spring")),
                    gpui::SpringAnimation::new(crate::motion::spring_snappy())
                        .to(1.0_f32)
                        .from(0.0_f32),
                    move |el, phase| {
                        let remain = 1.0 - phase;
                        el.opacity(phase.clamp(0.0, 1.0))
                            .relative()
                            .top(px(travel_y * remain))
                    },
                )
                .into_any_element()
            } else {
                panel = panel.opacity(1.0);
                panel.into_any_element()
            };
        gpui::deferred(
            gpui::anchored()
                .anchor(anchor)
                .position(position)
                .offset(offset)
                .snap_to_window_with_margin(px(EDGE_MARGIN))
                .child(animated),
        )
        .into_any_element()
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
                            .child(crate::selectable::label(
                                self.t("model.title"),
                            )),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(self.t("model.body"))),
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
            .on_click(cx.listener(|app, _event, _window, cx| {
                app.dismiss_model_info(cx);
            }))
    }

    fn model_upgrade(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::Button::new("model-upgrade-now", self.t("model.upgrade"))
            .variant(theme::ControlVariant::Primary)
            .size(theme::ControlSize::Small)
            .on_click(cx.listener(|app, _event, _window, cx| {
                app.dismiss_model_info(cx);
                app.note("notice.upgrade_later", cx);
            }))
    }

    fn model_menu(
        &self,
        max_height_px: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement + use<> {
        let outer = theme::menu(
            "model-list-content",
            self.t("model.menu_title"),
            &self.theme,
            &self.ui,
            cx,
        )
        .occlude()
        .w(px(368.))
        .p_0()
        .overflow_hidden();

        let pad = self.theme.space(8.);
        let gap = self.theme.space(4.);
        let mut menu = theme::scroll_area("model-menu-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_model_menu"))
            .debug_selector(|| "model-menu-scroll".to_owned())
            .w_full()
            .max_h_viewport(px(max_height_px))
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
            let row_id = SharedString::from(format!("tier-{}", tier_key(tier)));
            let title = div()
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .child(
                    theme::icons::sliders_horizontal()
                        .size(px(13.))
                        .flex_none()
                        .text_color(if !locked && selected {
                            self.theme.status_active()
                        } else {
                            self.theme.muted()
                        }),
                )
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
                            .child(crate::selectable::label(
                                self.t("model.pro"),
                            )),
                    )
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
                            .text_color(self.theme.status_active()),
                    )
                });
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
        menu = menu.child(theme::h_divider()).child(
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

pub const fn surface_supports_drawer(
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
