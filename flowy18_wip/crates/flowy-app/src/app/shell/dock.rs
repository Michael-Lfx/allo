use crate::app::{FlowyApp, Section, product_mark};
use flowy_ui as theme;
use gpui::{
    Animation, AnimationExt, Context, SharedString, Window, div, prelude::*, px,
};

#[derive(Clone, Copy)]
enum DockIcon {
    NewTask,
    Board,
    Library,
    Skills,
    Personalization,
    Task,
}

impl DockIcon {
    fn render(self) -> theme::icons::Icon {
        match self {
            Self::NewTask => theme::icons::square_pen(),
            Self::Board => theme::icons::layout_grid(),
            Self::Library => theme::icons::library(),
            Self::Skills => theme::icons::sparkles(),
            Self::Personalization => theme::icons::sliders_horizontal(),
            Self::Task => theme::icons::list_check(),
        }
    }
}

/// Single-frame read snapshot sampled once per `dock_scroll` render so sidebar
/// sections never re-scan `AgentHandle::list_sessions()` multiple times per frame.
struct DockSessionSnapshot {
    sessions: Vec<flowy_agent::SessionSummary>,
    active_session: Option<String>,
    busy_ids: Vec<String>,
    session_attentions:
        std::collections::HashMap<String, Vec<flowy_agent::AttentionItem>>,
}

impl FlowyApp {
    pub fn dock(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let name = self.auth.session.as_ref().map_or_else(
            || self.t("dock.user_fallback"),
            |session| session.display_name.clone(),
        );
        let initial = name.chars().next().unwrap_or('F').to_string();

        let dock_width = self.dock_display_width();
        let resize_a11y = self.t("a11y.resize_dock");
        div()
            .id("dock")
            .w(px(dock_width))
            .flex_shrink_0()
            .h_full()
            .flex()
            .flex_row()
            .bg(self.theme.dock())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .when(!self.custom_caption_bar, |col| {
                        col.child(self.dock_top_bar(cx))
                    })
                    .child(self.dock_scroll(&name, window, cx))
                    .child(self.dock_footer(&name, &initial, cx)),
            )
            .child(theme::h_resize_handle(
                "dock-resize",
                resize_a11y,
                &self.theme,
                cx.listener(|app, event: &gpui::MouseDownEvent, _, cx| {
                    app.begin_dock_resize(event.position, cx);
                }),
                cx.listener(|app, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        cx.stop_propagation();
                        app.reset_dock_width(cx);
                    }
                }),
            ))
            .child(theme::v_divider(&self.theme))
    }

    fn dock_scroll(
        &self,
        _name: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let (
            active_work,
            board_blockers,
            board_active,
            board_selected,
            chief_selected,
            new_task_selected,
            chief_preview,
            snapshot,
        ) = {
            let studio = self.studio.read(cx);
            let in_chat = self.section == Section::Studio
                && studio.surface == flowy_studio::StudioSurface::Chat;
            let sessions = studio.agent.list_sessions();
            let default_preview = sessions
                .iter()
                .find(|session| !session.archived)
                .and_then(|session| studio.agent.session_preview(&session.id))
                .map(|text| {
                    flowy_studio::sanitize_user_facing_summary(&text, &|k| {
                        self.t(k)
                    })
                });
            let session_attentions = studio.session_attention_map().clone();
            let mut busy_ids = studio.agent.busy_session_ids();
            let mut busy_roots: Vec<String> = busy_ids
                .iter()
                .map(|id| studio.agent.root_session_id(id))
                .collect();
            busy_ids.append(&mut busy_roots);
            busy_ids.sort();
            busy_ids.dedup();
            let snapshot = DockSessionSnapshot {
                sessions,
                active_session: studio.agent.active_session_id(),
                busy_ids,
                session_attentions,
            };
            (
                studio.total_active_work_count(),
                studio.board_blocker_count(),
                studio.board_active_count(),
                self.section == Section::Board
                    && studio.surface == flowy_studio::StudioSurface::Board,
                in_chat,
                self.section == Section::Studio && !in_chat,
                default_preview,
                snapshot,
            )
        };
        let board_row = item_row(
            self.theme,
            "board",
            self.t("dock.board"),
            board_selected,
            DockIcon::Board,
        )
        .when(board_blockers > 0, |row| {
            let caption = self.theme.caption_size();
            row.child(div().flex_1().min_w_0()).child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(self.theme.status_attention_bg())
                    .font(theme::ui_font())
                    .text_size(caption)
                    .line_height(caption * 1.5)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.status_attention())
                    .child(board_blockers.to_string()),
            )
        })
        .when(board_blockers == 0 && board_active > 0, |row| {
            let caption = self.theme.caption_size();
            row.child(div().flex_1().min_w_0()).child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(self.theme.status_active_bg())
                    .font(theme::ui_font())
                    .text_size(caption)
                    .line_height(caption * 1.5)
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(self.theme.status_active())
                    .child(board_active.to_string()),
            )
        })
        .on_click(cx.listener(|app, _event, _window, cx| {
            app.select_navigation("board", Section::Board, cx);
        }));
        let skills_selected =
            matches!(self.section, Section::Skills | Section::MySkills);
        let skills_row = item_row(
            self.theme,
            "skills",
            self.t("more.skills"),
            skills_selected,
            DockIcon::Skills,
        )
        .on_click(cx.listener(|app, _event, _window, cx| {
            app.select_navigation("skills", Section::Skills, cx);
        }));

        // Top core 4 entries: New Task, Visual Board, Library, Skills.
        let navigation = div()
            .flex()
            .flex_col()
            .gap_1()
            .child(Self::nav_item(
                &self.theme,
                "new-task",
                self.t("dock.new_task"),
                new_task_selected,
                Section::Studio,
                DockIcon::NewTask,
                cx,
            ))
            .child(board_row)
            .child(Self::nav_item(
                &self.theme,
                "library",
                self.t("dock.library"),
                self.section == Section::Library,
                Section::Library,
                DockIcon::Library,
                cx,
            ))
            .child(skills_row);
        let mut secondary = div()
            .mx_2()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(div().my_1().child(theme::h_divider(&self.theme)));
        secondary = secondary.child(Self::quiet_nav_item(
            &self.theme,
            "personalization",
            self.t("more.personal"),
            self.section == Section::More,
            Section::More,
            DockIcon::Personalization,
            cx,
        ));

        theme::scroll_area("dock-scroll", &self.theme)
            .a11y_label(self.t("a11y.scroll_dock"))
            .flex_1()
            .min_h_0()
            .viewport_style(|v| v.flex().flex_col().pt_3().pb_3())
            .child(self.chief_assistant_card(
                active_work,
                chief_selected,
                chief_preview,
                window,
                cx,
            ))
            .child(navigation)
            .child(self.task_section(&snapshot, window, cx))
            .child(secondary)
    }

    fn chief_assistant_card(
        &self,
        active_work: usize,
        selected: bool,
        latest_preview: Option<String>,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let hovered_state =
            window.use_keyed_state("dock-chief-hovered", cx, |_, _| false);
        let hovered = *hovered_state.read(cx);
        let scale = theme::motion::travel_scale(self.theme.motion_policy());
        let is_working = active_work > 0;
        let badge_core = div()
            .size(px(34.))
            .flex_shrink_0()
            .rounded(self.theme.radius_tile())
            .overflow_hidden()
            .shadow_sm()
            .flex()
            .items_center()
            .justify_center()
            .child(product_mark(34.));
        let badge = if is_working && scale > 0.0 {
            badge_core
                .with_animation(
                    "dock-chief-pulse",
                    Animation::new(theme::motion::PULSE)
                        .repeat()
                        .with_easing(theme::motion::pulsing_sine()),
                    move |el, t| {
                        el.opacity(0.14_f32.mul_add(t, 0.86))
                            .relative()
                            .top(px(-1.5 * scale * t))
                    },
                )
                .into_any_element()
        } else if hovered && scale > 0.0 {
            badge_core
                .relative()
                .top(px(-1.2 * scale))
                .into_any_element()
        } else {
            badge_core.into_any_element()
        };

        let title = self.t("dock.chief_assistant");
        let subtitle_text = latest_preview.unwrap_or_else(|| {
            if is_working {
                let count = active_work.to_string();
                self.tf("dock.chief_working", &[("count", count.as_str())])
            } else {
                self.t("dock.chief_idle")
            }
        });
        let subtitle = div()
            .flex()
            .items_center()
            .gap(px(5.))
            .min_w_0()
            .when(is_working, |row| {
                row.child(running_dot("dock-chief-active-dot", self.theme))
            })
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.caption_size())
                    .text_color(if is_working {
                        self.theme.status_active()
                    } else {
                        self.theme.muted()
                    })
                    .child(subtitle_text),
            );

        let hover_bg = if selected {
            self.theme.card()
        } else {
            self.theme.dock_hover()
        };
        let border_color = if is_working {
            self.theme.status_active().opacity(0.55)
        } else if hovered || selected {
            self.theme.ink().opacity(0.18)
        } else {
            self.theme.hairline()
        };
        let active_tint = self.theme.status_active();
        let flow_bar = if is_working {
            let track = div()
                .w_full()
                .h(px(2.))
                .rounded_full()
                .overflow_hidden()
                .bg(active_tint.opacity(0.16));
            if scale > 0.0 {
                let runner = div()
                    .h_full()
                    .w(gpui::relative(0.42))
                    .rounded_full()
                    .bg(active_tint)
                    .with_animation(
                        "dock-chief-flow",
                        Animation::new(theme::motion::RING_PULSE).repeat(),
                        move |el, t| {
                            // Smooth left-to-right sweep with soft edge fade.
                            let fade =
                                (t * std::f32::consts::PI).sin().max(0.25);
                            el.relative()
                                .left(gpui::relative(t.mul_add(1.18, -0.30)))
                                .opacity(fade)
                        },
                    );
                Some(track.child(runner))
            } else {
                Some(
                    track.child(
                        div()
                            .h_full()
                            .w(gpui::relative(0.55))
                            .rounded_full()
                            .bg(active_tint),
                    ),
                )
            }
        } else {
            None
        };

        theme::interactive("dock-chief-assistant", title.clone(), &self.theme)
            .mx_2()
            .mb_3()
            .px(self.theme.space(8.))
            .py(px(9.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .gap(px(6.))
            .bg(if is_working {
                self.theme.status_active_bg()
            } else if selected {
                self.theme.card()
            } else {
                self.theme.dock()
            })
            .when(selected || is_working || hovered, gpui::Styled::shadow_sm)
            .hover(move |card| card.bg(hover_bg))
            .on_hover(move |active, window, cx| {
                let changed = hovered_state.update(cx, |state, cx| {
                    if *state == *active {
                        return false;
                    }
                    *state = *active;
                    cx.notify();
                    true
                });
                if changed {
                    window.refresh();
                }
            })
            .on_click(cx.listener(|app, _event, _window, cx| {
                app.close_dock_popovers();
                app.push_section(Section::Studio, cx);
                app.studio.update(
                    cx,
                    flowy_studio::StudioPanel::open_chief_assistant,
                );
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .child(badge)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(4.))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .font(theme::ui_font())
                                            .text_size(self.theme.body_size())
                                            .font_weight(
                                                gpui::FontWeight::MEDIUM,
                                            )
                                            .text_color(self.theme.ink())
                                            .child(title),
                                    )
                                    .when(is_working, |row| {
                                        let caption = self.theme.caption_size();
                                        row.child(
                                            div()
                                                .flex_none()
                                                .px(px(6.))
                                                .py(px(1.))
                                                .rounded_full()
                                                .bg(self.theme.card())
                                                .font(theme::ui_font())
                                                .text_size(caption)
                                                .line_height(caption * 1.5)
                                                .font_weight(
                                                    gpui::FontWeight::MEDIUM,
                                                )
                                                .text_color(
                                                    self.theme.status_active(),
                                                )
                                                .child(active_work.to_string()),
                                        )
                                    })
                                    .when(!is_working && hovered, |row| {
                                        row.child(
                                            theme::icons::arrow_right()
                                                .size(px(13.))
                                                .text_color(self.theme.muted()),
                                        )
                                    }),
                            )
                            .child(subtitle),
                    ),
            )
            .when_some(flow_bar, gpui::ParentElement::child)
    }

    fn quiet_nav_item(
        theme: &flowy_ui::ResolvedTheme,
        id: &'static str,
        label: String,
        selected: bool,
        section: Section,
        icon: DockIcon,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        quiet_row(*theme, id, label, selected, icon).on_click(cx.listener(
            move |app, _event, _window, cx| {
                app.select_navigation(id, section, cx);
            },
        ))
    }

    fn nav_item(
        theme: &flowy_ui::ResolvedTheme,
        id: &'static str,
        label: String,
        selected: bool,
        section: Section,
        icon: DockIcon,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let row = item_row(*theme, id, label, selected, icon);
        let row = if id == "new-task" {
            row.debug_selector(|| "dock-nav-item".into())
        } else {
            row
        };
        row.on_click(cx.listener(move |app, _event, _window, cx| {
            app.select_navigation(id, section, cx);
        }))
    }

    pub(in crate::app) fn select_navigation(
        &mut self,
        id: &str,
        section: Section,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_dock_popovers();
        if id == "new-task" {
            self.start_library_conversation(cx);
            return;
        }
        if matches!(section, Section::Skills | Section::More) {
            self.notice = None;
            if self.section == section {
                self.apply_section(section, cx);
                return;
            }
        }
        self.push_section(section, cx);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one row reads better than a struct built at each call site"
    )]
    fn conversation_row(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        row_id: String,
        session_id: String,
        title: String,
        selected: bool,
        pinned: bool,
        busy: bool,
        attention: Option<flowy_agent::AttentionSeverity>,
        leading: impl IntoElement,
        selector: &'static str,
    ) -> impl IntoElement {
        let menu_open = self
            .session_menu
            .as_ref()
            .is_some_and(|menu| menu.session_id == session_id);
        let hovered = window.use_keyed_state(
            SharedString::from(format!(
                "conversation-row-hovered-{session_id}"
            )),
            cx,
            |_, _| false,
        );
        let show_menu = *hovered.read(cx) || menu_open;
        let unread_count = if busy {
            0
        } else {
            self.notifications.session_unread_count(&session_id)
        };
        let has_unread = unread_count > 0;
        let show_unread_badge =
            !busy && attention.is_none() && !show_menu && unread_count > 0;
        let a11y_label = if has_unread {
            let auto_unread = self
                .notifications
                .session_automation_unread_count(&session_id);
            if auto_unread > 0 {
                format!(
                    "{title} ({unread_count}, {})",
                    self.t("notifications.kind_automation")
                )
            } else {
                format!("{title} ({unread_count})")
            }
        } else {
            title.clone()
        };
        let open_id = session_id.clone();
        let right_id = session_id.clone();
        theme::interactive(row_id, a11y_label, &self.theme)
            .mx_2()
            .px(self.theme.space(8.))
            .py(self.theme.space(4.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap_2()
            .bg(if selected {
                self.theme.dock_selected()
            } else {
                self.theme.dock()
            })
            .when(show_menu, |row| row.bg(self.theme.dock_selected()))
            .hover(|row| row.bg(self.theme.dock_selected()))
            .on_hover({
                let hovered = hovered;
                move |active, window, cx| {
                    let changed = hovered.update(cx, |state, cx| {
                        if *state == *active {
                            return false;
                        }
                        *state = *active;
                        cx.notify();
                        true
                    });
                    if changed {
                        window.refresh();
                    }
                }
            })
            .debug_selector(move || selector.into())
            .child(leading)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(self.theme.body_size())
                    .when(has_unread, |el| {
                        el.font_weight(gpui::FontWeight::BOLD)
                    })
                    .child(title),
            )
            .when(pinned && !show_menu, |row| {
                row.child(
                    theme::icons::pin()
                        .size(px(12.))
                        .text_color(self.theme.muted()),
                )
            })
            .when_some(attention, |row, severity| {
                row.child(attention_dot(self.theme, severity))
            })
            .when(show_unread_badge, |row| {
                row.child(unread_badge(self.theme, unread_count))
            })
            .when(busy, |row| {
                row.child(running_dot(
                    SharedString::from(format!("dock-running-{session_id}")),
                    self.theme,
                ))
            })
            .when(show_menu, |row| {
                row.child(self.conversation_row_actions(
                    window,
                    cx,
                    &session_id,
                ))
            })
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(move |app, event: &gpui::MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    app.open_session_menu_at(&right_id, event.position, cx);
                }),
            )
            .on_click(cx.listener(move |app, _event, _window, cx| {
                app.close_dock_popovers();
                app.push_section(Section::Studio, cx);
                app.studio.update(cx, |panel, cx| {
                    panel.open_session_focusing_attention(&open_id, cx);
                });
                cx.notify();
            }))
    }

    fn dock_attention_subrows(
        &self,
        session_id: &str,
        items: &[flowy_agent::AttentionItem],
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut col = div().ml_6().mr_2().mb_1().flex().flex_col().gap(px(2.));
        for (ix, item) in items.iter().take(4).enumerate() {
            let state_key = match item.kind {
                flowy_agent::AttentionKind::PendingCard => {
                    "board.state_needs_approval"
                }
                flowy_agent::AttentionKind::NeedsVerification => {
                    "chat.status_needs_verification"
                }
                flowy_agent::AttentionKind::DeliveryFailed => {
                    "chat.status_delivery_failed"
                }
                flowy_agent::AttentionKind::Partial => "chat.status_partial",
                flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                    "notice.legacy_waiting_no_card"
                }
                flowy_agent::AttentionKind::Failed
                | flowy_agent::AttentionKind::VerificationFailed => {
                    "chat.status_error"
                }
            };
            let title_clean =
                flowy_studio::ports::redact_trace_text(item.title.trim());
            let label = if title_clean.is_empty() {
                self.t(state_key)
            } else {
                format!("{} · {title_clean}", self.t(state_key))
            };
            let nav_target = flowy_studio::AttentionNavTarget::from_item(item);
            let dot = attention_dot(self.theme, item.severity);
            let a11y = self.tf(
                "a11y.sidebar_attention_target_titled",
                &[("title", label.as_str())],
            );
            col = col.child(
                theme::interactive(
                    SharedString::from(format!("dock-attn-{session_id}-{ix}")),
                    a11y,
                    &self.theme,
                )
                .debug_selector(|| "dock-attention-item".to_owned())
                .w_full()
                .min_w_0()
                .px(self.theme.space(6.))
                .py(px(2.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|row| row.bg(self.theme.dock_hover()))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(dot)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(label),
                )
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.close_dock_popovers();
                    app.push_section(Section::Studio, cx);
                    app.studio.update(cx, |panel, cx| {
                        panel.open_attention_target(nav_target.clone(), cx);
                    });
                    cx.notify();
                })),
            );
        }
        col
    }

    /// The conversation's only right-hand button. It sits in the same slot as
    /// the project's edit button, the rightmost action.
    fn conversation_row_actions(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
        session_id: &str,
    ) -> impl IntoElement {
        let id = session_id.to_owned();
        div()
            .id(format!("task-actions-{session_id}"))
            .flex()
            .items_center()
            .flex_shrink_0()
            .debug_selector(|| "task-actions".into())
            .child(theme::anchor_trigger(
                dock_icon_button(
                    format!("task-options-hit-{session_id}"),
                    theme::IconButton::new(
                        format!("task-options-{session_id}"),
                        self.t("library.more"),
                        theme::icons::ellipsis(),
                    )
                    .disabled(self.conversation_delete_busy()),
                    &self.theme,
                    window,
                    cx.listener({
                        move |app, _, _, cx| {
                            cx.stop_propagation();
                            app.toggle_session_menu(&id, cx);
                        }
                    }),
                ),
                format!("task-menu-trigger-{session_id}"),
                &self.ui,
            ))
    }

    fn task_rows(
        &self,
        snapshot: &DockSessionSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let sessions: Vec<_> = snapshot
            .sessions
            .iter()
            .filter(|session| !session.archived)
            .cloned()
            .collect();
        let active = &snapshot.active_session;
        let busy_ids = &snapshot.busy_ids;
        if sessions.is_empty() {
            return div()
                .px_4()
                .py_1()
                .text_size(self.theme.body_size())
                .text_color(self.theme.muted())
                .child(self.t("dock.no_tasks"));
        }
        let session_ids: Vec<String> =
            sessions.iter().map(|s| s.id.clone()).collect();
        let flip = window.use_keyed_state("dock-task-flip", cx, |_, _| {
            theme::motion::FlipState::default()
        });
        flip.update(cx, |state, _| state.reconcile(&session_ids, 32.0));
        let policy = self.theme.motion_policy();
        let mut rows = div().flex().flex_col();
        for (index, session) in sessions.into_iter().enumerate() {
            let id = format!("task-{index}");
            let session_id = session.id;
            let title = if session.title.is_empty() {
                self.t("dock.new_task")
            } else {
                session.title
            };
            let selected = active.as_deref() == Some(session_id.as_str());
            let pinned = session.pinned;
            let busy = busy_ids.contains(&session_id);
            let items = snapshot
                .session_attentions
                .get(&session_id)
                .map_or(&[][..], Vec::as_slice);
            let severity = attention_severity_for(items);
            let flip_offset = flip.read(cx).offset_for(&session_id);
            let leading = if session.workspace_root.is_some() {
                theme::icons::folder()
            } else {
                DockIcon::Task.render()
            };
            let row = self.conversation_row(
                window,
                cx,
                id,
                session_id.clone(),
                title,
                selected,
                pinned,
                busy,
                severity,
                leading,
                "task-row",
            );
            let row_with_sub = div().flex().flex_col().child(row).when(
                !items.is_empty(),
                |col| {
                    col.child(self.dock_attention_subrows(
                        &session_id,
                        items,
                        cx,
                    ))
                },
            );
            let row_el = theme::motion::flip_row(
                SharedString::from(format!(
                    "task-flip-{session_id}-{}",
                    flip_offset.map_or(0, |(epoch, _)| epoch)
                )),
                flip_offset,
                policy,
                row_with_sub,
            );
            rows = rows.child(row_el);
        }
        rows
    }

    fn task_section(
        &self,
        snapshot: &DockSessionSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let open = self.tasks_open;
        let toggle =
            cx.listener(|app, _event: &gpui::ClickEvent, _window, cx| {
                app.toggle_tasks_section(cx);
            });
        let mut section = div().child(self.section_header(
            window,
            cx,
            "task-group-header",
            "dock.tasks",
            open,
            toggle,
        ));
        if open {
            section = section.child(self.task_rows(snapshot, window, cx));
        }
        section
    }

    fn section_header(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
        id: &'static str,
        title_key: &'static str,
        open: bool,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let hovered = window.use_keyed_state(
            gpui::SharedString::from(format!("{id}-hovered")),
            cx,
            |_, _| false,
        );
        let row_hovered = *hovered.read(cx);
        let line = body_line_height(&self.theme, window);
        let title = self.t(title_key);
        let toggle_label = self.tf(
            if open { "dock.collapse" } else { "dock.expand" },
            &[("name", title.as_str())],
        );
        let header = theme::interactive(id, toggle_label, &self.theme)
            .mx_2()
            .px(self.theme.space(8.))
            .py(self.theme.space(4.))
            .rounded(self.theme.radius_control())
            .flex()
            .items_center()
            .gap_2()
            .bg(self.theme.dock())
            .hover(|row| row.bg(self.theme.dock_selected()))
            .on_hover({
                let hovered = hovered;
                move |active, window, cx| {
                    let changed = hovered.update(cx, |state, cx| {
                        if *state == *active {
                            return false;
                        }
                        *state = *active;
                        cx.notify();
                        true
                    });
                    if changed {
                        window.refresh();
                    }
                }
            })
            .debug_selector(move || id.into())
            .on_click(on_click)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(self.theme.caption_size())
                            .line_height(line)
                            .text_color(self.theme.muted())
                            .child(title),
                    )
                    .when(row_hovered, |label| {
                        let disclosure = if open {
                            theme::icons::chevron_down()
                        } else if self.i18n.locale().is_rtl() {
                            theme::icons::chevron_left()
                        } else {
                            theme::icons::chevron_right()
                        };
                        label.child(
                            disclosure
                                .size(px(12.))
                                .text_color(self.theme.muted()),
                        )
                    }),
            );
        div().pt_4().child(header)
    }

    pub(in crate::app) fn toggle_tasks_section(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_dock_popovers();
        self.tasks_open = !self.tasks_open;
        cx.notify();
    }

    fn dock_footer(
        &self,
        name: &str,
        initial: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let unread_count = self.notifications.unread_count();
        let bell_color = if self.notification_popover {
            self.theme.ink()
        } else {
            self.theme.toolbar_icon()
        };
        let user_text_size = (self.theme.body_size() - px(1.)).max(px(12.));
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .px_2()
                    .py_2()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        theme::anchor_trigger(
                            theme::interactive(
                                "dock-user",
                                name.to_string(),
                                &self.theme,
                            )
                            .flex_1()
                            .min_w_0()
                            .h(px(32.))
                            .px(px(6.))
                            .rounded(self.theme.radius_control())
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(self.user_menu, |row| {
                                row.bg(self.theme.dock_selected())
                            })
                            .hover(|row| row.bg(self.theme.dock_hover()))
                            .on_click(cx.listener(
                                |app, _event, _window, cx| {
                                    cx.stop_propagation();
                                    app.toggle_user_menu(cx);
                                },
                            )),
                            "dock-user",
                            &self.ui,
                        )
                        .child(dock_avatar(&self.theme, initial))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font(theme::ui_font())
                                .text_size(user_text_size)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(name.to_string()),
                        ),
                    )
                    .child(theme::anchor_trigger(
                        theme::IconButton::new(
                            "dock-bell-btn",
                            self.t("a11y.open_notifications"),
                            theme::icons::bell()
                                .size(px(16.))
                                .text_color(bell_color),
                        )
                        .extent(px(32.))
                        .badge_count(unread_count)
                        .render_interactive(
                            &self.theme,
                            cx.listener(|app, _event, _window, cx| {
                                cx.stop_propagation();
                                app.toggle_notification_popover(cx);
                            }),
                        )
                        .when(self.notification_popover, |btn| {
                            btn.bg(self.theme.dock_selected())
                        }),
                        "dock-bell",
                        &self.ui,
                    )),
            )
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "every theme helper in this dock module takes the theme by reference"
)]
fn body_line_height(
    theme: &flowy_ui::ResolvedTheme,
    window: &Window,
) -> gpui::Pixels {
    window.pixel_snap(theme.multiline_line_height())
}

/// A dock action icon.
///
/// `IconButton::render` erases to `AnyElement`, which no longer exposes the
/// interactive surface, so the hit target that the anchor and the tooltip
/// attach to lives on this shell. The square matches the row's text line.
/// `ControlSize::Small` is taller than that line, so revealing it on hover
/// grew the row and shifted the list.
#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "every theme helper in this dock module takes the theme by reference"
)]
fn dock_icon_button(
    id: impl Into<gpui::ElementId>,
    button: theme::IconButton,
    theme: &flowy_ui::ResolvedTheme,
    window: &Window,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    div().id(id).flex_shrink_0().child(
        button
            .extent(body_line_height(theme, window))
            .render(theme, on_click),
    )
}

fn quiet_row(
    theme: flowy_ui::ResolvedTheme,
    id: &'static str,
    label: String,
    selected: bool,
    icon: DockIcon,
) -> flowy_ui::InteractiveDiv {
    theme::interactive(id, label.clone(), &theme)
        .px(theme.space(8.))
        .py(theme.space(4.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .gap_2()
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.dock()
        })
        .text_color(if selected { theme.ink() } else { theme.muted() })
        .hover(|row| row.bg(theme.dock_hover()).text_color(theme.ink()))
        .child(icon.render().size(px(14.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(theme.caption_size())
                .child(label),
        )
}

fn item_row(
    theme: flowy_ui::ResolvedTheme,
    id: impl Into<gpui::ElementId>,
    label: String,
    selected: bool,
    icon: DockIcon,
) -> flowy_ui::InteractiveDiv {
    theme::nav_item(id, label, selected, icon.render(), &theme)
        .rounded(theme.radius_control())
}

pub(super) fn dock_avatar(
    theme: &flowy_ui::ResolvedTheme,
    initial: &str,
) -> impl IntoElement {
    div()
        .size(px(28.))
        .flex_none()
        .rounded_full()
        .bg(theme.ink())
        .text_color(theme.on_ink())
        .flex()
        .items_center()
        .justify_center()
        .text_size(theme.caption_size())
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(initial.to_string())
}

fn running_dot(
    id: impl Into<gpui::ElementId>,
    theme: theme::ResolvedTheme,
) -> gpui::AnyElement {
    theme::motion::live_dot(id, theme.status_active(), theme.motion_policy())
}

fn attention_severity_for(
    items: &[flowy_agent::AttentionItem],
) -> Option<flowy_agent::AttentionSeverity> {
    if items
        .iter()
        .any(|i| i.severity == flowy_agent::AttentionSeverity::Error)
    {
        Some(flowy_agent::AttentionSeverity::Error)
    } else if !items.is_empty() {
        Some(flowy_agent::AttentionSeverity::Warning)
    } else {
        None
    }
}

fn attention_dot(
    theme: theme::ResolvedTheme,
    severity: flowy_agent::AttentionSeverity,
) -> impl IntoElement {
    let color = match severity {
        flowy_agent::AttentionSeverity::Error => theme.danger(),
        flowy_agent::AttentionSeverity::Warning => theme.status_attention(),
    };
    div().size(px(6.)).flex_shrink_0().rounded_full().bg(color)
}

fn unread_badge(
    theme: theme::ResolvedTheme,
    unread_count: usize,
) -> gpui::AnyElement {
    if unread_count <= 1 {
        div()
            .debug_selector(|| "dock-unread-dot".to_owned())
            .size(px(6.))
            .flex_shrink_0()
            .rounded_full()
            .bg(theme.accent())
            .into_any_element()
    } else {
        let label = if unread_count > 9 {
            "9+".to_owned()
        } else {
            unread_count.to_string()
        };
        div()
            .debug_selector(|| "dock-unread-pill".to_owned())
            .min_w(px(16.))
            .h(px(16.))
            .px(px(4.))
            .flex_shrink_0()
            .rounded(theme.radius_pill())
            .bg(theme.accent())
            .text_color(theme.on_accent())
            .font(theme::ui_font())
            .text_size(px(10.))
            .line_height(px(14.))
            .font_weight(gpui::FontWeight::MEDIUM)
            .flex()
            .items_center()
            .justify_center()
            .child(label)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use crate::app::{FlowyApp, Screen};
    use crate::session::SessionStore;
    use gpui::{TestAppContext, px};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn dock_uses_shared_ring_pulse_duration_token() {
        assert_eq!(
            flowy_ui::motion::RING_PULSE,
            std::time::Duration::from_millis(1600)
        );
    }

    #[gpui::test]
    fn dock_paints_main_nav_rows_cleanly(cx: &mut TestAppContext) {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "flowy-dock-render-test-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create test root");

        let (app, vcx) = cx.add_window_view(|window, cx| {
            FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.screen = Screen::Main;
                app.ota.checked = true;
                cx.notify();
            });
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();

        let nav = vcx
            .debug_bounds("dock-nav-item")
            .expect("dock-nav-item must be painted");
        assert!(nav.size.width > px(0.));
        assert!(nav.size.height > px(0.));

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
