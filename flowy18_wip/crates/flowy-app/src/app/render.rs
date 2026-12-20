//! Root window `Render` implementation, main canvas layout, and appearance sync.

use std::rc::Rc;
use std::sync::Arc;

use flowy_ui::prelude::*;
use gpui::{Context, Window, div, prelude::*, px};
use gpui_kit::base::input::Copy;

use super::{
    FlowyApp, FocusNext, FocusPrevious, InsertIndent, NavigateBack,
    NavigateForward, OpenSearch, Screen, Section, ToggleDock, auth,
    notifications, personalization, runtime, settings, shell, skills, state,
};

impl FlowyApp {
    fn main_canvas(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let mut canvas = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .relative()
            .flex()
            .flex_row();
        canvas = match self.section {
            Section::More => {
                let top_bar = self
                    .section_top_bar(
                        "more-top-bar",
                        self.t("dock.memory"),
                        None,
                        cx,
                    )
                    .into_any_element();
                canvas.child(personalization::render_personalization_page(
                    personalization::PersonalizationPageProps {
                        top_bar,
                        controller: &self.personalization,
                        i18n: &self.i18n,
                        ui: &self.ui,
                        theme: self.theme,
                    },
                    window,
                    cx,
                ))
            }
            Section::Skills => {
                let actions = skills::render_market_top_bar_actions(
                    &self.skills,
                    &self.i18n,
                    &self.ui,
                    self.theme,
                    cx,
                );
                let top_bar = self
                    .section_top_bar(
                        "skills-top-bar",
                        self.t("more.skills"),
                        Some(actions),
                        cx,
                    )
                    .into_any_element();
                canvas.child(skills::render_market_canvas(
                    skills::MarketViewProps {
                        skills: &self.skills,
                        i18n: &self.i18n,
                        theme: self.theme,
                        top_bar,
                    },
                    window,
                    cx,
                ))
            }
            Section::MySkills => {
                let actions = skills::render_mine_top_bar_actions(
                    &self.skills,
                    &self.i18n,
                    self.theme,
                    cx,
                );
                let top_bar = self
                    .section_top_bar(
                        "my-skills-top-bar",
                        self.t("skills.mine"),
                        actions,
                        cx,
                    )
                    .into_any_element();
                canvas.child(skills::render_mine_canvas(
                    skills::MineViewProps {
                        skills: &self.skills,
                        prefs: &self.prefs,
                        i18n: &self.i18n,
                        theme: self.theme,
                        top_bar,
                    },
                    cx,
                ))
            }
            Section::Automation => {
                let top_bar = self
                    .section_top_bar(
                        "automation-top-bar",
                        self.t("dock.automation"),
                        None,
                        cx,
                    )
                    .into_any_element();
                let banner = flowy_studio::render_notice_banner(
                    self.notice,
                    &self.i18n,
                    self.theme,
                )
                .map(IntoElement::into_any_element);
                canvas.child(self.automation_view.update(cx, |view, cx| {
                    view.render_surface(top_bar, banner, cx)
                }))
            }
            Section::AiHardware => {
                let top_bar = self
                    .section_top_bar(
                        "ai-hardware-top-bar",
                        self.t("dock.ai_hardware"),
                        None,
                        cx,
                    )
                    .into_any_element();
                let i18n = self.i18n.clone();
                canvas.child(self.ai_hardware.update(cx, |view, cx| {
                    view.render_surface(top_bar, &i18n, cx)
                }))
            }
            Section::Creation => {
                let entries = self.library.read(cx).opus_entries().to_vec();
                let catalog =
                    self.studio.read(cx).agent.creation_catalog_path();
                let session_models =
                    self.studio.read(cx).catalog.models.clone();
                let session_tier = self.cloud_sync.read(cx).effective_tier();
                let session_model = self.prefs.model;
                let fresh = if self.creation.read(cx).needs_locale(&self.i18n) {
                    Some(self.i18n.clone())
                } else {
                    None
                };
                let theme = self.theme;
                let ui = self.ui.clone();
                let desk = self.creation.update(cx, |desk, cx| {
                    if let Some(i18n) = fresh {
                        desk.install(i18n);
                    }
                    desk.sync_text_tier(
                        session_model,
                        &session_models,
                        session_tier,
                    );
                    desk.show(entries, theme, ui, catalog, window, cx)
                });
                canvas.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(self.section_top_bar(
                            "creation-top-bar",
                            self.t("dock.creation"),
                            None,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .w_full()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .child(desk),
                        ),
                )
            }
            Section::Library => {
                let library_actions = self
                    .library
                    .update(cx, |panel, cx| panel.render_top_bar_actions(cx));
                canvas.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .flex()
                        .flex_col()
                        .child(self.section_top_bar(
                            "library-top-bar",
                            self.t("dock.library"),
                            Some(library_actions),
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(self.library.clone()),
                        ),
                )
            }
            Section::Updates => {
                let on_action = Self::updates_action_handler(cx);
                let on_board = Rc::clone(&on_action);
                let board_btn = flowy_ui::Button::new(
                    "updates-open-board",
                    self.t("updates.open_board"),
                )
                .secondary()
                .size(flowy_ui::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_board(
                        super::updates::UpdatesAction::OpenBoard,
                        window,
                        cx,
                    );
                })
                .into_any_element();
                let top_bar = self
                    .section_top_bar(
                        "updates-top-bar",
                        self.t("updates.title"),
                        Some(board_btn),
                        cx,
                    )
                    .into_any_element();
                let items = self.updates_items(cx);
                let notice = self.notice;
                let theme = self.theme;
                let page = super::updates::render_updates_page(
                    super::updates::UpdatesPageProps {
                        top_bar,
                        notice,
                        items: &items,
                        state: &mut self.updates,
                        theme,
                        i18n: &self.i18n,
                        on_action,
                    },
                    cx,
                );
                if self.updates.pending_restore_focus {
                    self.updates.pending_restore_focus = false;
                    let target_focus = self
                        .updates
                        .selected_item_id
                        .as_deref()
                        .and_then(|id| self.updates.item_focus_handles.get(id))
                        .or_else(|| {
                            self.updates.item_focus_handles.values().next()
                        });
                    if let Some(fh) = target_focus {
                        window.focus(fh, cx);
                    }
                }
                canvas.child(page)
            }
            Section::Studio | Section::Board => {
                let progress = self.setup.as_ref().and_then(|setup| {
                    runtime::setup::background_progress(
                        setup, self.theme, &self.i18n, cx,
                    )
                });
                let canvas = canvas.flex_col().children(progress);
                let studio = self.studio.clone();
                if self.section == Section::Studio
                    && self.active_dialog == state::ActiveDialog::QuickSearch
                {
                    // Typing and async results each paint the modal. GPUI
                    // invalidates the underlying view on notify or resize.
                    canvas.child(
                        studio.cached(
                            gpui::StyleRefinement::default()
                                .flex_1()
                                .min_h_0()
                                .w_full(),
                        ),
                    )
                } else {
                    canvas.child(studio)
                }
            }
        };
        if self.section != Section::Updates
            && self.updates.return_snapshot.is_some()
            && !self.ui.overlays.read(cx).modal_active()
        {
            canvas = canvas.child(super::updates::render_updates_return_bar(
                &self.i18n,
                Self::updates_action_handler(cx),
            ));
        }
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(self.theme.canvas())
            .text_color(self.theme.ink())
            .child(self.render_shell_top_bar(cx))
            .child(canvas)
    }
}

impl Render for FlowyApp {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        if let Some((recipient, epoch)) =
            self.studio.read(cx).agent.take_guardian_prompt()
        {
            let detail = format!(
                "{}\n\n{recipient}",
                self.i18n.t("settings.guardian_consent")
            );
            let answer = window.prompt(
                gpui::PromptLevel::Warning,
                &self.i18n.t("settings.guardian"),
                Some(&detail),
                &[
                    gpui::PromptButton::cancel(self.i18n.t("more.cancel")),
                    gpui::PromptButton::ok(self.i18n.t("card.tool_approve")),
                ],
                cx,
            );
            cx.spawn(async move |this, cx| {
                let allow = matches!(answer.await, Ok(1));
                let _ = this.update(cx, |app, cx| {
                    app.studio
                        .read(cx)
                        .agent
                        .answer_guardian_prompt(&recipient, epoch, allow);
                });
            })
            .detach();
        }
        if self.appearance_dirty {
            self.appearance_dirty = false;
            self.apply_appearance(window, cx);
        }
        let custom_caption_bar = flowy_ui::should_render_custom_caption_bar(
            cfg!(target_os = "macos"),
            cfg!(target_os = "windows"),
            window.window_decorations(),
        );
        if self.custom_caption_bar != custom_caption_bar {
            self.custom_caption_bar = custom_caption_bar;
            self.sync_studio_shell_nav(cx);
        }
        if let Some(setup) = &self.setup
            && setup.read(cx).blocking()
        {
            let mut root = div()
                .id("flowy")
                .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
                .on_action(|_: &FocusPrevious, window, cx| {
                    window.focus_prev(cx);
                })
                .size_full()
                .flex()
                .flex_col()
                .bg(self.theme.canvas())
                .font(flowy_ui::ui_font_for_locale(self.i18n.locale().code()));
            if self.custom_caption_bar {
                root = root.child(self.window_caption_bar(cx));
            }
            return root.child(runtime::setup::view(
                setup, self.theme, &self.i18n, true, cx,
            ));
        }
        self.apply_pending_input_text(window, cx);
        let board_modal_scope = (self.screen == Screen::Main
            && matches!(self.section, Section::Board | Section::Studio))
        .then(|| self.studio.read(cx).active_board_modal_scope(cx))
        .flatten()
        .map(gpui::SharedString::from);
        let dialog_modal = self
            .active_dialog
            .scope()
            .map(gpui::SharedString::from)
            .or_else(|| {
                (self.screen == Screen::Main
                    && self.section == Section::Library)
                    .then(|| self.library.read(cx).modal_scope())
                    .flatten()
            })
            .or_else(|| board_modal_scope.clone());
        let drawer_modal = (self.screen == Screen::Main
            && matches!(self.section, Section::Studio | Section::Board)
            && self.studio.read(cx).has_board_drawer())
        .then(|| gpui::SharedString::from("board-inspector-drawer"));
        let (modal, capture_backdrop) = if let Some(scope) = dialog_modal {
            (Some(scope), true)
        } else if let Some(scope) = drawer_modal {
            (Some(scope), false)
        } else {
            (None, true)
        };
        let modal_open = modal.is_some();
        let studio_popup_scope = self.studio.read(cx).active_popup_scope();
        let studio_surface_active =
            matches!(self.section, Section::Studio | Section::Board)
                && !self.studio.read(cx).has_board_drawer();
        let settings_picker = self.settings.read(cx).picker();
        let raw_memory_picker = self
            .personalization
            .read(cx)
            .local_memory()
            .read(cx)
            .picker();
        let memory_picker = match raw_memory_picker {
            personalization::MemoryPicker::ContactScope
                if self.screen == Screen::Main
                    && self.section == Section::More
                    && !modal_open =>
            {
                raw_memory_picker
            }
            personalization::MemoryPicker::EditorSubject
            | personalization::MemoryPicker::EditorScope
                if self.active_dialog == state::ActiveDialog::MemoryEditor =>
            {
                raw_memory_picker
            }
            _ => personalization::MemoryPicker::None,
        };
        let notification_popover = self.notifications.popover_open();
        let session_menu =
            self.conversation_actions.read(cx).session_menu().cloned();
        let skills_create_menu = self.skills.read(cx).create_menu();
        let popup = match settings_picker {
            settings::Picker::Language => Some("language-menu"),
            settings::Picker::Accent => Some("accent-menu"),
            settings::Picker::Density => Some("density-menu"),
            settings::Picker::None if memory_picker.scope().is_some() => {
                memory_picker.scope()
            }
            settings::Picker::None if !modal_open && self.user_menu => {
                Some("user-menu")
            }
            settings::Picker::None if !modal_open && self.tasks_drawer_open => {
                Some("a2-tasks-drawer")
            }
            settings::Picker::None if !modal_open && notification_popover => {
                Some("notification-popover")
            }
            settings::Picker::None if session_menu.is_some() => {
                Some("task-menu")
            }
            settings::Picker::None if !modal_open && skills_create_menu => {
                Some("skills-create-menu")
            }
            settings::Picker::None
                if !modal_open
                    && self.screen == Screen::Main
                    && (studio_surface_active
                        || studio_popup_scope
                            == Some("env-status-popover")) =>
            {
                studio_popup_scope
            }
            settings::Picker::None => None,
        }
        .map(gpui::SharedString::from)
        .or_else(|| {
            (!modal_open
                && self.screen == Screen::Main
                && self.section == Section::Library)
                .then(|| self.library.read(cx).popup_scope())
                .flatten()
        })
        .or_else(|| {
            (!modal_open
                && self.screen == Screen::Main
                && self.section == Section::Creation)
                .then(|| self.creation.read(cx).model_menu_scope(cx))
                .flatten()
                .map(gpui::SharedString::from)
        });
        let preview_open =
            self.active_dialog == state::ActiveDialog::ArtifactPreview;
        let modal_restore = (preview_open
            || (modal.is_none() && self.artifact_library.read(cx).has_view()))
        .then(|| self.artifact_library.read(cx).return_focus())
        .flatten()
        .or_else(|| {
            modal
                .is_none()
                .then(|| {
                    self.personalization.read(cx).memory_modal_restore_focus(cx)
                })
                .flatten()
        });
        let clear_memory_restore = modal.is_none() && modal_restore.is_some();
        self.ui.overlays.update(cx, |host, cx| {
            host.begin_frame(window);
            host.set_modal_with_options(
                modal,
                modal_restore.as_ref(),
                capture_backdrop,
                window,
                cx,
            );
            host.set_popup(popup, window, cx);
        });
        if clear_memory_restore {
            self.personalization.update(
                cx,
                personalization::PersonalizationController::clear_memory_restore_focus,
            );
        }
        self.artifact_library.update(cx, |coord, cx| {
            coord.reconcile_preview(preview_open, window, cx);
        });
        self.studio.update(cx, |panel, cx| {
            panel.drain_evicted_images(window, cx);
        });
        window.set_rem_size(px(f32::from(self.prefs.font_size) / 0.875));
        if self.screen == Screen::Main && !self.ota.read(cx).checked() {
            self.ota.update(cx, |ota, _| ota.set_checked(true));
            if !flowy_shell::is_isolated_e2e() {
                self.start_update_check(cx);
            }
        }
        // Window-scoped text selection / copy for `SelectableText` (gpui-base).
        // Mount as the root's first child, matching `gpui_kit::Root`. The
        // desktop shell owns its own window instead of using `open_window`.
        let mut root = div()
            .id("flowy")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(self.theme.canvas())
            .font(flowy_ui::ui_font_for_locale(self.i18n.locale().code()))
            .child(gpui_kit::base::TextSelectionLayer)
            .on_action(|_: &Copy, window, cx| {
                let text =
                    gpui_kit::base::TextSelection::selected_text(window, cx)
                        .trim()
                        .to_string();
                if text.is_empty() {
                    cx.propagate();
                    return;
                }
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
            })
            .on_action(|_: &FocusNext, window, cx| window.focus_next(cx))
            .on_action(|_: &FocusPrevious, window, cx| window.focus_prev(cx))
            .on_action(cx.listener(|app, _: &InsertIndent, window, cx| {
                if !app
                    .personalization
                    .update(cx, |ctrl, cx| ctrl.try_insert_indent(window, cx))
                {
                    window.focus_next(cx);
                }
            }))
            .on_action(cx.listener(|app, _: &ToggleDock, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.toggle_dock(cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateBack, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.navigate_back(cx);
            }))
            .on_action(cx.listener(|app, _: &NavigateForward, _, cx| {
                if app.ui.overlays.read(cx).modal_active() {
                    return;
                }
                app.navigate_forward(cx);
            }))
            .on_action(cx.listener(|app, _: &OpenSearch, _, cx| {
                if app.active_dialog != state::ActiveDialog::None
                    && app.active_dialog != state::ActiveDialog::QuickSearch
                {
                    return;
                }
                app.open_search(cx);
            }));
        if self.custom_caption_bar {
            root = root.child(self.window_caption_bar(cx));
        }
        let background = if self.screen == Screen::Login {
            let login_root = div()
                .id("login-root")
                .flex_1()
                .min_h_0()
                .w_full()
                .relative();
            #[cfg(target_os = "macos")]
            let login_root = login_root
                .flex()
                .flex_col()
                .child(
                    div()
                        .id("login-drag-strip")
                        .w_full()
                        .h(px(flowy_ui::TOP_BAR_HEIGHT))
                        .flex_shrink_0()
                        .window_control_area(gpui::WindowControlArea::Drag)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            |event, window, _cx| {
                                if event.click_count == 2 {
                                    window.titlebar_double_click();
                                }
                            },
                        ),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .child(self.render_login_view(cx)),
                );
            #[cfg(not(target_os = "macos"))]
            let login_root = login_root.child(self.render_login_view(cx));
            login_root
        } else {
            let weak_app = cx.entity().downgrade();
            let main_bg = div()
                .id("main-background")
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(self.main_canvas(window, cx));
            div()
                .id("main-background-wrap")
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(flowy_ui::PrepaintBounds::new(
                    main_bg,
                    move |bounds, cx| {
                        let next_w = f32::from(bounds.size.width);
                        let next_h = f32::from(bounds.size.height);
                        if next_w >= 200.0 || next_h >= 120.0 {
                            let _ = weak_app.update(cx, |app, cx| {
                                let w_changed = next_w >= 200.0
                                && ((app.shell_width_px - next_w).abs() > 2.0
                                    || shell::shell_top_bar::is_narrow_nav(
                                        app.shell_width_px,
                                    ) != shell::shell_top_bar::is_narrow_nav(
                                        next_w,
                                    ));
                                let h_changed = next_h >= 120.0
                                    && (app.shell_height_px - next_h).abs()
                                        > 0.5;
                                if w_changed {
                                    app.shell_width_px = next_w;
                                }
                                if h_changed {
                                    app.shell_height_px = next_h;
                                }
                                if w_changed || h_changed {
                                    let w = app.shell_width_px;
                                    let h = app.shell_height_px;
                                    app.studio.update(cx, |panel, _| {
                                        panel.set_shell_content_size_px(w, h);
                                    });
                                    cx.notify();
                                }
                            });
                        }
                    },
                ))
        };
        // gpui-pre has no `aria_hidden`; the modal layer still covers the
        // background, it just cannot hide it from the accessibility tree.
        root = root.child(background);
        root = match self.active_dialog {
            state::ActiveDialog::None => root,
            state::ActiveDialog::Settings => {
                root.child(self.render_settings_modal(cx))
            }
            state::ActiveDialog::RemoteSkill => {
                root.child(skills::render_skill_shelf_layer(
                    &skills::ShelfModalProps {
                        skills: &self.skills,
                        prefs: &self.prefs,
                        i18n: &self.i18n,
                        ui: &self.ui,
                        theme: self.theme,
                    },
                    cx,
                ))
            }
            state::ActiveDialog::Skill(_)
            | state::ActiveDialog::SkillUnlock(_)
            | state::ActiveDialog::SkillDocs(_)
            | state::ActiveDialog::SkillScriptConfirm => {
                let props = skills::SkillDetailProps {
                    skills: &self.skills,
                    active_dialog: self.active_dialog,
                    plan: self.prefs.plan,
                    i18n: &self.i18n,
                    ui: &self.ui,
                    theme: self.theme,
                };
                root.children(skills::render_skill_dialog_layers(&props, cx))
            }
            state::ActiveDialog::Invite => {
                root.child(settings::render_invite_layer(
                    &self.settings,
                    &self.i18n,
                    self.theme,
                    &self.ui,
                    cx,
                ))
            }
            state::ActiveDialog::Import
            | state::ActiveDialog::Knowledge
            | state::ActiveDialog::MemoryEditor
            | state::ActiveDialog::MemoryDetail
            | state::ActiveDialog::MemoryForgetConfirm
            | state::ActiveDialog::MemorySubjectEditor
            | state::ActiveDialog::MemoryDiscardConfirm => {
                root.children(personalization::render_modal_layers(
                    self.active_dialog,
                    &self.personalization,
                    &self.i18n,
                    self.theme,
                    &self.ui,
                    cx,
                ))
            }
            state::ActiveDialog::Legal(doc) => {
                root.child(self.render_legal_modal(doc, cx))
            }
            state::ActiveDialog::ArtifactPreview => root.child(
                shell::artifact_library::render_artifact_preview_layer(
                    &self.artifact_library,
                    cx,
                ),
            ),
            state::ActiveDialog::ConversationDelete => {
                let automation_count = self
                    .conversation_actions
                    .read(cx)
                    .delete_target_id()
                    .map_or(0, |id| self.conversation_automation_count(id, cx));
                root.child(
                    shell::conversation_actions::render_conversation_delete_layer(
                        &self.conversation_actions,
                        automation_count,
                        &self.i18n,
                        self.theme,
                        &self.ui,
                        cx,
                    ),
                )
            }
            state::ActiveDialog::ConversationRename => root.child(
                shell::conversation_actions::render_conversation_rename_layer(
                    &self.conversation_actions,
                    &self.i18n,
                    self.theme,
                    &self.ui,
                    cx,
                ),
            ),
            state::ActiveDialog::QuickSearch => {
                root.child(self.render_quick_search_modal(cx))
            }
        };
        if self.active_dialog == state::ActiveDialog::None
            && board_modal_scope.is_some()
            && let Some(board_modal) = self
                .studio
                .update(cx, |panel, cx| panel.board_modal_layer(cx))
        {
            root = root.child(board_modal);
        }
        let menu = settings::render_picker_menu(
            settings_picker,
            &self.settings,
            &self.prefs,
            &self.i18n,
            self.theme,
            &self.ui,
            cx,
        )
        .or_else(|| {
            let local_memory =
                self.personalization.read(cx).local_memory().clone();
            personalization::render_memory_picker_menu(
                memory_picker,
                &local_memory,
                &self.i18n,
                self.theme,
                &self.ui,
                cx,
            )
        })
        .or_else(|| {
            if modal_open {
                None
            } else if self.user_menu {
                Some((
                    "user-menu",
                    shell::shell_top_bar::USER_AVATAR_ANCHOR_ID,
                    self.render_account_menu(cx).into_any_element(),
                ))
            } else if self.tasks_drawer_open {
                Some((
                    "a2-tasks-drawer",
                    shell::shell_top_bar::TASKS_DRAWER_ANCHOR_ID,
                    self.render_tasks_drawer_popover(cx),
                ))
            } else if notification_popover {
                Some((
                    "notification-popover",
                    shell::shell_top_bar::USER_AVATAR_ANCHOR_ID,
                    self.render_notification_popover(cx).into_any_element(),
                ))
            } else if skills_create_menu {
                Some((
                    "skills-create-menu",
                    "skills-create",
                    skills::render_skills_create_menu(
                        &self.skills,
                        &self.i18n,
                        &self.ui,
                        self.theme,
                        cx,
                    )
                    .into_any_element(),
                ))
            } else {
                None
            }
        });
        let library_popup_open = self.section == Section::Library
            && self.library.read(cx).popup_scope().is_some();
        let app_popover_open =
            menu.is_some() || session_menu.is_some() || library_popup_open;
        let rtl = self.i18n.locale().is_rtl();
        if let Some((id, anchor, content)) = menu {
            let popover = flowy_ui::popover(
                id, anchor, content, &self.ui, window, cx, rtl,
            );
            root = root.child(popover);
        }
        if let Some(menu) = &session_menu {
            root = root.child(flowy_ui::popover(
                "task-menu",
                menu.anchor_id.clone(),
                shell::conversation_actions::render_session_menu(
                    shell::conversation_actions::SessionMenuProps {
                        controller: &self.conversation_actions,
                        session_id: &menu.session_id,
                        i18n: &self.i18n,
                        theme: self.theme,
                        ui: &self.ui,
                    },
                    window,
                    cx,
                ),
                &self.ui,
                window,
                cx,
                self.i18n.locale().is_rtl(),
            ));
        }
        if self.screen == Screen::Main
            && !modal_open
            && !app_popover_open
            && let Some(popover) = self.studio.update(cx, |panel, cx| {
                panel.render_global_status_popover(window, cx)
            })
        {
            root = root.child(popover);
        }
        if self.prefs.activity && self.screen == Screen::Main {
            root = root.child(settings::render_activity_floater(
                &self.i18n, self.theme,
            ));
        }
        if self.screen == Screen::Main
            && !self.ui.overlays.read(cx).modal_active()
            && let Some(banner) =
                shell::conversation_actions::render_archive_undo_banner(
                    &self.conversation_actions,
                    self.prefs.activity,
                    &self.i18n,
                    self.theme,
                    cx,
                )
        {
            root = root.child(banner);
        }
        if self.storage_error
            && self.screen == Screen::Main
            && !self.ui.overlays.read(cx).modal_active()
        {
            let dismiss = self.t("model.got_it");
            root = root.child(
                flowy_ui::Notice::new(
                    "session-storage-error",
                    self.t("notice.session_storage_failed"),
                )
                .error()
                .bordered()
                .trailing(
                    flowy_ui::Button::new(
                        "dismiss-session-storage-error",
                        dismiss,
                    )
                    .secondary()
                    .size(flowy_ui::ControlSize::Small)
                    .on_click(cx.listener(
                        |app, _, _, cx| {
                            app.dismiss_storage_error(cx);
                        },
                    )),
                )
                .absolute()
                .top(px(16.))
                .right(px(16.))
                .max_w(px(480.))
                .p_3()
                .bg(self.theme.card())
                .text_color(self.theme.ink()),
            );
        }
        root
    }
}

impl FlowyApp {
    fn login_view_action_handler(
        cx: &Context<'_, Self>,
    ) -> auth::LoginViewActionHandler {
        let weak = cx.entity().downgrade();
        Rc::new(move |action, _window, cx| {
            let _ = weak.update(cx, |app, cx| match action {
                auth::LoginViewAction::Submit => app.submit_login(cx),
                auth::LoginViewAction::Resend => {
                    app.auth.update(cx, auth::AuthController::send_login_code);
                }
                auth::LoginViewAction::Diagnose => {
                    app.auth
                        .update(cx, auth::AuthController::run_login_diagnose);
                }
                auth::LoginViewAction::ChangeEmail => {
                    app.auth
                        .update(cx, auth::AuthController::reset_login_to_email);
                }
                auth::LoginViewAction::OpenLegal(doc) => {
                    app.open_legal(doc, cx);
                }
                auth::LoginViewAction::CloseLegal => app.close_legal(cx),
            });
        })
    }

    fn render_login_view(&self, cx: &Context<'_, Self>) -> auth::LoginView {
        auth::LoginView::from_controller(
            self.auth.read(cx),
            self.active_dialog == state::ActiveDialog::None,
            self.i18n.clone(),
            self.ui.clone(),
            Self::login_view_action_handler(cx),
        )
    }

    fn render_legal_modal(
        &self,
        doc: state::LegalDoc,
        cx: &Context<'_, Self>,
    ) -> auth::LegalModalView {
        auth::LegalModalView::new(
            doc,
            self.i18n.clone(),
            self.ui.clone(),
            Self::login_view_action_handler(cx),
        )
    }

    fn render_settings_modal(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let weak = cx.entity().downgrade();
        let on_ota_action: runtime::ota::AboutSettingsActionHandler =
            Arc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |app, cx| match action {
                    runtime::ota::AboutSettingsAction::CheckNow => {
                        app.start_update_check(cx);
                    }
                    runtime::ota::AboutSettingsAction::Download => {
                        app.start_update_download(cx);
                    }
                    runtime::ota::AboutSettingsAction::Install => {
                        app.start_update_install(cx);
                    }
                });
            });
        let ota = self.ota.read(cx);
        let about_body = runtime::ota::AboutSettingsView {
            status: ota.status().clone(),
            error_detail: ota.error_detail().map(str::to_owned),
            theme: self.theme,
            i18n: self.i18n.clone(),
            on_action: on_ota_action,
        }
        .into_any_element();
        settings::render_settings_layer(
            settings::SettingsLayerProps {
                settings: &self.settings,
                session: self.auth.read(cx).session(),
                plan: self.prefs.plan,
                credits: &self.studio.read(cx).credits,
                prefs: &self.prefs,
                i18n: &self.i18n,
                ui: &self.ui,
                theme: self.theme,
                about_body,
                environment: self.setup.as_ref().map(|setup| {
                    runtime::setup::view(
                        setup, self.theme, &self.i18n, false, cx,
                    )
                }),
            },
            cx,
        )
    }

    fn render_notification_popover(
        &self,
        cx: &Context<'_, Self>,
    ) -> notifications::NotificationsPopover {
        let weak = cx.entity().downgrade();
        let on_action: notifications::NotificationsPopoverActionHandler =
            Rc::new(move |action, _window, cx| {
                let _ = weak.update(cx, |app, cx| match action {
                    notifications::NotificationsPopoverAction::SelectTab(
                        tab,
                    ) => app.select_notification_tab(tab, cx),
                    notifications::NotificationsPopoverAction::MarkAllRead => {
                        app.mark_all_notifications_read(cx);
                    }
                    notifications::NotificationsPopoverAction::Activate(
                        key,
                    ) => app.activate_notification_by_key(&key, cx),
                });
            });
        notifications::NotificationsPopover::from_center(
            &self.notifications,
            self.i18n.clone(),
            self.ui.clone(),
            on_action,
        )
    }
}
