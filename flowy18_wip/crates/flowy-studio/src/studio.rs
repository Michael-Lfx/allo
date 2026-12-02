use flowy_ui as theme;
use gpui::{Context, FontWeight, SharedString, Window, div, prelude::*, px};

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

    pub(crate) fn workspace(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let mut column = div()
            .id("workspace")
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(self.theme.canvas())
            .text_color(self.theme.ink())
            .relative()
            .flex()
            .flex_col();
        let chrome = self.surface != crate::panel::StudioSurface::Automation;
        if chrome {
            column = column.child(self.top_bar(window, cx));
        }
        if let Some(notice) = self.notice {
            let message = self.t(notice);
            column = column.child(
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
            );
        }
        let is_board = self.surface == crate::panel::StudioSurface::Board;
        // The drawer sits only beside Home and Chat, never on the Global Visual
        // Board, Automation, or placeholder surfaces.
        let content = if self.surface == crate::panel::StudioSurface::Home {
            self.studio(window, cx).into_any_element()
        } else if self.surface == crate::panel::StudioSurface::Chat {
            self.chat_canvas(cx).into_any_element()
        } else if is_board {
            self.board_canvas(window, cx)
        } else if self.surface == crate::panel::StudioSurface::Automation {
            if let Some(page) = &self.automation_page {
                self.automation_manager(page, window, cx).into_any_element()
            } else {
                self.automation_canvas(window, cx).into_any_element()
            }
        } else {
            self.section_page().into_any_element()
        };
        let drawer = (surface_supports_right_drawer(self.surface)
            && self.right_drawer_open)
            .then(|| self.right_sheet_drawer(window, cx).into_any_element());
        column = column.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(content)
                .children(drawer),
        );
        if chrome && !self.has_board_drawer() {
            let rtl = self.i18n.locale().is_rtl();
            match self.popover {
                ActivePopover::None => {}
                ActivePopover::ModelInfo => {
                    column = column.child(theme::popover_above(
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
                    column = column.child(theme::popover_above(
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
                    column = column.child(theme::popover_above(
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
                    column = column.child(theme::popover_above(
                        "composer-workspace-picker",
                        "composer-workspace-trigger",
                        self.workspace_picker_menu(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::EnvStatus => {
                    column = column.child(theme::popover(
                        "env-status-popover",
                        "env-status-trigger",
                        self.env_status_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::BgTasks => {
                    column = column.child(theme::popover_above(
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
                    column = column.child(theme::popover_above(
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
                    column = column.child(theme::popover(
                        "conversation-automations-popover",
                        "conversation-automations-trigger",
                        self.conversation_automations_popover(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
                ActivePopover::Credits => {
                    column = column.child(theme::popover(
                        "credit-card",
                        "credit-pill-trigger",
                        self.credit_card(cx),
                        &self.ui,
                        window,
                        cx,
                        rtl,
                    ));
                }
            }
        }
        if self.drawer_resize.is_some() {
            column = column.child(flowy_ui::panel_resize_capture(
                cx.listener(|panel, event, _, cx| {
                    panel.update_drawer_resize(event, cx);
                }),
                cx.listener(|panel, _event, _, cx| {
                    panel.finish_drawer_resize(cx);
                }),
            ));
        }
        let weak_panel = cx.entity().downgrade();
        theme::PrepaintBounds::new(column, move |bounds, cx| {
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
        if self.surface == crate::panel::StudioSurface::Board {
            return div()
                .id("studio-space-breadcrumb")
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .min_w_0()
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .whitespace_nowrap()
                        .child(self.t("board.title")),
                )
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.muted())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(format!(
                            "\u{00b7} {}",
                            self.t("board.subtitle")
                        )),
                );
        }
        if self.surface == crate::panel::StudioSurface::Chat {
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
                .child(
                    div()
                        .min_w_0()
                        .flex_shrink(1.0)
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(title),
                )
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
                    let pill = theme::interactive(
                        "chat-workspace-path",
                        a11y,
                        &self.theme,
                    )
                    .debug_selector(|| "chat-workspace-path".to_owned())
                    .flex_shrink(1.0)
                    .min_w_0()
                    .max_w(px(280.))
                    .h(px(24.))
                    .px(self.theme.space(8.))
                    .rounded(self.theme.radius_pill())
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
                            pill,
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
        // Blank Home stays calm and chrome-free.
        div().id("studio-space-breadcrumb")
    }

    fn top_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let in_chat = self.surface == crate::panel::StudioSurface::Chat;
        let supports_drawer = surface_supports_right_drawer(self.surface);
        let is_blank_home = self.surface == crate::panel::StudioSurface::Home;
        let can_return_to_chat = self.surface
            == crate::panel::StudioSurface::Home
            && self.agent.has_messages();
        let deliverable_count = self.deliverable_count(cx);
        let deliverables_label = if deliverable_count > 0 {
            let count = deliverable_count.to_string();
            self.tf("studio.deliverables_count", &[("count", count.as_str())])
        } else {
            self.t("chat.deliverables")
        };
        let drawer_open = self.right_drawer_open;
        let env_needs_attention =
            !matches!(self.local_env.overall, crate::ports::EnvSeverity::Ready);
        let rtl = self.i18n.locale().is_rtl();

        let deliverables_trigger = (supports_drawer
            && (in_chat || deliverable_count > 0))
            .then(|| {
                let button = theme::interactive(
                    "deliverables",
                    deliverables_label.clone(),
                    &self.theme,
                )
                .h(self.theme.control_height(theme::ControlSize::Small))
                .px(self.theme.space(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(if drawer_open {
                    self.theme.border_strong()
                } else {
                    self.theme.canvas()
                })
                .bg(if drawer_open {
                    self.theme.soft()
                } else {
                    self.theme.canvas()
                })
                .flex()
                .items_center()
                .gap(px(5.))
                .text_color(if drawer_open {
                    self.theme.ink()
                } else {
                    self.theme.muted()
                })
                .cursor_pointer()
                .hover(|style| {
                    style.bg(self.theme.soft()).text_color(self.theme.ink())
                })
                .child(theme::icons::panel_right().size(px(15.)))
                .when(deliverable_count > 0, |btn| {
                    btn.child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(self.theme.radius_pill())
                            .bg(self.theme.soft())
                            .font(theme::ui_font())
                            .text_size(self.theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(deliverable_count.to_string()),
                    )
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

        let bar = div()
            .h(px(48.))
            .px(self.theme.space(20.))
            .flex()
            .items_center()
            .justify_between()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .child(self.space_breadcrumb(window, cx)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .when(can_return_to_chat, |row| {
                        row.child(
                            theme::Button::new(
                                "return-to-chat",
                                self.t("studio.return_to_chat"),
                            )
                            .variant(theme::ControlVariant::Secondary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(|panel, _, _, cx| {
                                    panel.set_surface(
                                        crate::panel::StudioSurface::Chat,
                                        cx,
                                    );
                                }),
                            ),
                        )
                    })
                    .when(in_chat, |row| {
                        row.children(self.conversation_automations_trigger(cx))
                    })
                    .children(deliverables_trigger)
                    .when(env_needs_attention, |row| {
                        row.child(self.env_status_pill(cx))
                    })
                    .child(self.credit_pill(cx)),
            );

        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(bar)
            .when(!is_blank_home, |col| {
                col.child(theme::h_divider(&self.theme))
            })
    }

    fn env_status_pill(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let dot_color = self.theme.status_attention();
        let label = self.t("env.pill_attention");
        theme::anchor_trigger(
            theme::interactive("env-status-pill", label.clone(), &self.theme)
                .px(self.theme.space(10.))
                .py(px(4.))
                .rounded(self.theme.radius_pill())
                .bg(self.theme.status_attention_bg())
                .flex()
                .items_center()
                .gap(px(6.))
                .font(theme::ui_font())
                .text_size(self.theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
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
            // click-triggered popover is open, so grazing the top bar never
            // dismisses an active Model or Env popover.
            if self.popover == ActivePopover::None {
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
        theme::anchor_trigger(
            theme::interactive(
                "credit-pill",
                self.credits_label(),
                &self.theme,
            )
            .px(self.theme.space(12.))
            .py(self.theme.space(4.))
            .rounded(self.theme.radius_pill())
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
            .child(theme::icons::sparkles())
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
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
                    .child(self.t(plan)),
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

    fn section_page(&self) -> impl IntoElement {
        div().flex_1().flex().items_center().justify_center().child(
            div()
                .w(px(460.))
                .bg(self.theme.card())
                .border_1()
                .border_color(self.theme.hairline())
                .rounded(self.theme.radius_card())
                .p(self.theme.space(32.))
                .flex()
                .flex_col()
                .gap(self.theme.space(12.))
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.page_title_size())
                        .font_weight(FontWeight::MEDIUM)
                        .child(self.placeholder_title()),
                )
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .text_color(self.theme.muted())
                        .child(self.placeholder_detail()),
                ),
        )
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
                            .child(label),
                    ),
            )
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .child(value),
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
                    .child(label),
            )
            .children(value.map(|text| {
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.helper_size())
                    .child(text)
            }))
    }
}

const fn surface_supports_right_drawer(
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
    use super::surface_supports_right_drawer;
    use crate::panel::StudioSurface;

    #[test]
    fn right_drawer_only_renders_on_home_and_chat_surfaces() {
        assert!(surface_supports_right_drawer(StudioSurface::Home));
        assert!(surface_supports_right_drawer(StudioSurface::Chat));
        assert!(!surface_supports_right_drawer(StudioSurface::Board));
        assert!(!surface_supports_right_drawer(StudioSurface::Automation));
        assert!(!surface_supports_right_drawer(StudioSurface::Placeholder {
            title_key: "dock.create",
            detail_key: "section.create",
        }));
    }
}
