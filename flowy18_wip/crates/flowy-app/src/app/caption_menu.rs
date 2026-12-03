use super::{FlowyApp, Screen, Section, settings};
use flowy_studio::StudioPanel;
use flowy_ui as theme;
use gpui::{App, Context, FontWeight, Window, div, prelude::*, px};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CaptionMenu {
    File,
    Edit,
    View,
}

impl CaptionMenu {
    const ALL: [Self; 3] = [Self::File, Self::Edit, Self::View];

    pub(super) const fn id(self) -> &'static str {
        match self {
            Self::File => "caption-menu-file",
            Self::Edit => "caption-menu-edit",
            Self::View => "caption-menu-view",
        }
    }

    pub(super) const fn popover_id(self) -> &'static str {
        match self {
            Self::File => "caption-menu-file-popover",
            Self::Edit => "caption-menu-edit-popover",
            Self::View => "caption-menu-view-popover",
        }
    }

    const fn label_key(self) -> &'static str {
        match self {
            Self::File => "menubar.file",
            Self::Edit => "menubar.edit",
            Self::View => "menubar.view",
        }
    }
}

#[derive(Clone, Copy)]
enum EditCommand {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    SelectAll,
}

impl EditCommand {
    fn dispatch(
        self,
        focus: Option<gpui::FocusHandle>,
        window: &mut Window,
        cx: &mut App,
    ) {
        use gpui_kit::base::input::{Copy, Cut, Paste, Redo, SelectAll, Undo};

        let run = |action: Box<dyn gpui::Action>,
                   window: &mut Window,
                   cx: &mut App| {
            if let Some(handle) = focus {
                window.focus(&handle, cx);
                handle.dispatch_action(action.as_ref(), window, cx);
            } else {
                window.dispatch_action(action, cx);
            }
        };

        match self {
            Self::Undo => run(Box::new(Undo), window, cx),
            Self::Redo => run(Box::new(Redo), window, cx),
            Self::Cut => run(Box::new(Cut), window, cx),
            Self::Copy => run(Box::new(Copy), window, cx),
            Self::Paste => run(Box::new(Paste), window, cx),
            Self::SelectAll => run(Box::new(SelectAll), window, cx),
        }
    }
}

#[derive(Clone, Copy)]
enum MenuCommand {
    NewTask,
    Import,
    QuickSearch,
    Settings,
    Quit,
    Edit(EditCommand),
    ToggleDock,
    ToggleDrawer,
    Section(&'static str, Section),
    Back,
    Forward,
    Appearance,
}

enum MenuEntry {
    Divider,
    Item {
        id: &'static str,
        label: String,
        shortcut: Option<&'static str>,
        disabled: bool,
        command: MenuCommand,
    },
}

impl FlowyApp {
    pub(super) fn close_caption_menu(&mut self) {
        self.caption_menu = None;
        self.caption_menu_saved_focus = None;
    }

    fn toggle_caption_menu(
        &mut self,
        target: CaptionMenu,
        window: &Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.screen != Screen::Main {
            return;
        }
        if self.caption_menu == Some(target) {
            self.close_caption_menu();
            cx.notify();
            return;
        }
        let saved_focus = if self.caption_menu.is_none() {
            window.focused(cx)
        } else {
            self.caption_menu_saved_focus.take()
        };
        self.dismiss_transient_popovers(cx);
        self.studio.update(cx, |panel, cx| {
            if panel.active_board_modal_scope().is_some() {
                panel.close_board_modal(cx);
            }
        });
        self.caption_menu_saved_focus = saved_focus;
        self.caption_menu = Some(target);
        cx.notify();
    }

    pub(super) fn caption_menu_bar(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let caption = self.theme.text_metrics(theme::TextRole::Caption);
        let hover_bg = self.theme.soft();
        let hover_ink = self.theme.ink();
        let default_ink = self.theme.muted();

        let mut bar =
            div().h_full().flex_none().flex().items_center().gap(px(2.));
        for target in CaptionMenu::ALL {
            let id = target.id();
            let open = self.caption_menu == Some(target);
            let label = self.t(target.label_key());
            let trigger = theme::interactive(id, label.clone(), &self.theme)
                .h(px(22.))
                .px(px(8.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .occlude()
                .font(theme::ui_font())
                .text_size(caption.size)
                .line_height(caption.line_height)
                .font_weight(FontWeight::NORMAL)
                .text_color(if open { hover_ink } else { default_ink })
                .when(open, |el| el.bg(hover_bg))
                .hover(move |style| style.bg(hover_bg).text_color(hover_ink))
                .capture_any_mouse_down(|_event, window, _cx| {
                    window.prevent_default();
                })
                .on_hover(cx.listener(move |app, &hovered, _window, cx| {
                    if hovered
                        && app.caption_menu.is_some()
                        && app.caption_menu != Some(target)
                    {
                        app.caption_menu = Some(target);
                        cx.notify();
                    }
                }))
                .on_click(cx.listener(move |app, _event, window, cx| {
                    cx.stop_propagation();
                    app.toggle_caption_menu(target, window, cx);
                }))
                .child(label)
                .debug_selector(move || id.to_owned());
            bar = bar.child(theme::anchor_trigger(trigger, id, &self.ui));
        }
        bar
    }

    pub(super) fn caption_menu_popover(
        &self,
        active: CaptionMenu,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut menu = theme::menu(
            active.popover_id(),
            self.t(active.label_key()),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(236.))
        .rounded(self.theme.modal_radius())
        .p(px(6.))
        .gap(px(2.))
        .on_click(cx.listener(|_app, _event, _window, cx| {
            cx.stop_propagation();
        }));

        for entry in self.caption_menu_entries(active, cx) {
            match entry {
                MenuEntry::Divider => {
                    menu = menu.child(
                        div().my(px(2.)).child(theme::h_divider(&self.theme)),
                    );
                }
                MenuEntry::Item {
                    id,
                    label,
                    shortcut,
                    disabled,
                    command,
                } => {
                    menu = menu.child(self.caption_menu_row(
                        id, label, shortcut, disabled, command, cx,
                    ));
                }
            }
        }
        menu
    }

    fn caption_menu_entries(
        &self,
        active: CaptionMenu,
        cx: &Context<'_, Self>,
    ) -> Vec<MenuEntry> {
        let item = |id: &'static str,
                    key: &'static str,
                    shortcut: Option<&'static str>,
                    disabled: bool,
                    command: MenuCommand| MenuEntry::Item {
            id,
            label: self.t(key),
            shortcut,
            disabled,
            command,
        };
        let plain =
            |id: &'static str, key: &'static str, command: MenuCommand| {
                item(id, key, None, false, command)
            };
        match active {
            CaptionMenu::File => vec![
                plain(
                    "caption-menu-file-new-task",
                    "dock.new_task",
                    MenuCommand::NewTask,
                ),
                plain(
                    "caption-menu-file-import",
                    "more.import_action",
                    MenuCommand::Import,
                ),
                item(
                    "caption-menu-file-search",
                    "titlebar.search",
                    Some("Ctrl+K"),
                    false,
                    MenuCommand::QuickSearch,
                ),
                MenuEntry::Divider,
                plain(
                    "caption-menu-file-settings",
                    "dock.settings",
                    MenuCommand::Settings,
                ),
                MenuEntry::Divider,
                item(
                    "caption-menu-file-quit",
                    "menubar.quit",
                    Some("Ctrl+Q"),
                    false,
                    MenuCommand::Quit,
                ),
            ],
            CaptionMenu::Edit => vec![
                item(
                    "caption-menu-edit-undo",
                    "menubar.undo",
                    Some("Ctrl+Z"),
                    false,
                    MenuCommand::Edit(EditCommand::Undo),
                ),
                item(
                    "caption-menu-edit-redo",
                    "menubar.redo",
                    Some("Ctrl+Y"),
                    false,
                    MenuCommand::Edit(EditCommand::Redo),
                ),
                MenuEntry::Divider,
                item(
                    "caption-menu-edit-cut",
                    "menubar.cut",
                    Some("Ctrl+X"),
                    false,
                    MenuCommand::Edit(EditCommand::Cut),
                ),
                item(
                    "caption-menu-edit-copy",
                    "menubar.copy",
                    Some("Ctrl+C"),
                    false,
                    MenuCommand::Edit(EditCommand::Copy),
                ),
                item(
                    "caption-menu-edit-paste",
                    "menubar.paste",
                    Some("Ctrl+V"),
                    false,
                    MenuCommand::Edit(EditCommand::Paste),
                ),
                MenuEntry::Divider,
                item(
                    "caption-menu-edit-select-all",
                    "menubar.select_all",
                    Some("Ctrl+A"),
                    false,
                    MenuCommand::Edit(EditCommand::SelectAll),
                ),
            ],
            CaptionMenu::View => {
                let can_toggle_drawer = self.section == Section::Studio
                    && self.studio.read(cx).supports_drawer();
                let nav = self.shell_nav_state(cx);
                vec![
                    item(
                        "caption-menu-view-toggle-dock",
                        "titlebar.toggle_dock",
                        Some("Ctrl+B"),
                        false,
                        MenuCommand::ToggleDock,
                    ),
                    item(
                        "caption-menu-view-toggle-drawer",
                        "menubar.toggle_drawer",
                        None,
                        !can_toggle_drawer,
                        MenuCommand::ToggleDrawer,
                    ),
                    MenuEntry::Divider,
                    plain(
                        "caption-menu-view-board",
                        "dock.board",
                        MenuCommand::Section("board", Section::Board),
                    ),
                    plain(
                        "caption-menu-view-library",
                        "dock.library",
                        MenuCommand::Section("library", Section::Library),
                    ),
                    plain(
                        "caption-menu-view-skills",
                        "dock.skills",
                        MenuCommand::Section("skills", Section::Skills),
                    ),
                    MenuEntry::Divider,
                    item(
                        "caption-menu-view-back",
                        "titlebar.back",
                        Some("Alt+←"),
                        !nav.can_back,
                        MenuCommand::Back,
                    ),
                    item(
                        "caption-menu-view-forward",
                        "titlebar.forward",
                        Some("Alt+→"),
                        !nav.can_forward,
                        MenuCommand::Forward,
                    ),
                    MenuEntry::Divider,
                    plain(
                        "caption-menu-view-appearance",
                        "settings.appearance",
                        MenuCommand::Appearance,
                    ),
                ]
            }
        }
    }

    fn caption_menu_row(
        &self,
        id: &'static str,
        label: String,
        shortcut: Option<&'static str>,
        disabled: bool,
        command: MenuCommand,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let item_size = (self.theme.body_size() - px(1.)).max(px(12.));
        let caption = self.theme.text_metrics(theme::TextRole::Caption);
        let hover_bg = self.theme.account_menu_hover();
        let text_color = if disabled {
            self.theme.muted()
        } else {
            self.theme.ink()
        };

        theme::button(
            id,
            label.clone(),
            disabled,
            &self.theme,
            cx.listener(move |app, _event, window, cx| {
                cx.stop_propagation();
                app.run_caption_menu_command(command, window, cx);
            }),
        )
        .role(gpui::Role::MenuItem)
        .w_full()
        .h(px(30.))
        .px(px(8.))
        .rounded(self.theme.radius_control())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.))
        .when(!disabled, |row| row.hover(move |s| s.bg(hover_bg)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font(theme::ui_font())
                .text_size(item_size)
                .text_color(text_color)
                .child(label),
        )
        .when_some(shortcut, |row, hint| {
            row.child(
                div()
                    .flex_none()
                    .font(theme::ui_font())
                    .text_size(caption.size)
                    .line_height(caption.line_height)
                    .text_color(self.theme.muted())
                    .child(hint),
            )
        })
        .debug_selector(move || id.to_owned())
    }

    fn run_caption_menu_command(
        &mut self,
        command: MenuCommand,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if let MenuCommand::Edit(edit) = command {
            let focus = self.caption_menu_saved_focus.take();
            self.close_caption_menu();
            edit.dispatch(focus, window, cx);
            cx.notify();
            return;
        }
        self.close_caption_menu();
        match command {
            MenuCommand::NewTask => {
                self.select_navigation("new-task", Section::Studio, cx);
            }
            MenuCommand::Import => self.open_import(cx),
            MenuCommand::QuickSearch => self.open_search(cx),
            MenuCommand::Settings => {
                self.open_settings_page(settings::Page::General, cx);
            }
            MenuCommand::Quit => cx.quit(),
            MenuCommand::Edit(_) => {}
            MenuCommand::ToggleDock => self.toggle_dock(cx),
            MenuCommand::ToggleDrawer => {
                if self.section == Section::Studio {
                    self.studio.update(cx, StudioPanel::toggle_drawer);
                }
            }
            MenuCommand::Section(id, section) => {
                self.select_navigation(id, section, cx);
            }
            MenuCommand::Back => self.navigate_back(cx),
            MenuCommand::Forward => self.navigate_forward(cx),
            MenuCommand::Appearance => {
                self.open_settings_page(settings::Page::Appearance, cx);
            }
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::test_support::{open_sized_app, settle_frames, test_root};
    use gpui::{Focusable, Modifiers, TestAppContext, point};

    #[gpui::test]
    fn caption_menu_edit_actions_restore_focus_and_update_active_input(
        cx: &TestAppContext,
    ) {
        let root = test_root("caption-menu-edit");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 800.);
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            cx.notify();
        });
        settle_frames(&mut vcx);

        let supports_custom_caption = vcx.update(|window, _| {
            theme::should_render_custom_caption_bar(
                cfg!(target_os = "macos"),
                cfg!(target_os = "windows"),
                window.window_decorations(),
            )
        });
        if !supports_custom_caption {
            return;
        }

        let prompt_focus = app.read_with(&vcx, |app, cx| {
            app.studio.read(cx).prompt.read(cx).focus_handle(cx)
        });
        vcx.update(|window, cx| prompt_focus.focus(window, cx));
        settle_frames(&mut vcx);

        vcx.simulate_input("alpha beta");
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, cx| {
                app.studio.read(cx).prompt.read(cx).value()
            }),
            "alpha beta"
        );

        let edit_trigger = vcx
            .debug_bounds("caption-menu-edit")
            .expect("edit trigger mounts on Main screen");
        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::Edit));
            assert_eq!(
                app.caption_menu_saved_focus.as_ref(),
                Some(&prompt_focus)
            );
        });

        let select_all_btn = vcx
            .debug_bounds("caption-menu-edit-select-all")
            .expect("select all row renders");
        vcx.simulate_click(select_all_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert!(app.caption_menu.is_none());
            assert!(app.caption_menu_saved_focus.is_none());
            assert_eq!(
                app.studio
                    .read(cx)
                    .prompt
                    .read(cx)
                    .selected_text()
                    .to_string(),
                "alpha beta"
            );
        });
        assert_eq!(
            vcx.update(|window, cx| window.focused(cx)),
            Some(prompt_focus.clone())
        );

        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let copy_btn = vcx
            .debug_bounds("caption-menu-edit-copy")
            .expect("copy row renders");
        vcx.simulate_click(copy_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            vcx.update(|_, cx| {
                cx.read_from_clipboard().and_then(|item| item.text())
            }),
            Some("alpha beta".to_owned())
        );

        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let cut_btn = vcx
            .debug_bounds("caption-menu-edit-cut")
            .expect("cut row renders");
        vcx.simulate_click(cut_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, cx| {
                app.studio.read(cx).prompt.read(cx).value()
            }),
            ""
        );

        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let undo_btn = vcx
            .debug_bounds("caption-menu-edit-undo")
            .expect("undo row renders");
        vcx.simulate_click(undo_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, cx| {
                app.studio.read(cx).prompt.read(cx).value()
            }),
            "alpha beta"
        );

        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let redo_btn = vcx
            .debug_bounds("caption-menu-edit-redo")
            .expect("redo row renders");
        vcx.simulate_click(redo_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, cx| {
                app.studio.read(cx).prompt.read(cx).value()
            }),
            ""
        );

        vcx.simulate_click(edit_trigger.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let paste_btn = vcx
            .debug_bounds("caption-menu-edit-paste")
            .expect("paste row renders");
        vcx.simulate_click(paste_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        assert_eq!(
            app.read_with(&vcx, |app, cx| {
                app.studio.read(cx).prompt.read(cx).value()
            }),
            "alpha beta"
        );
    }

    #[gpui::test]
    fn caption_menu_hover_scrub_mutual_exclusion_dismiss_and_login_hiding(
        cx: &TestAppContext,
    ) {
        let root = test_root("caption-menu-behavior");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 800.);
        app.update(&mut vcx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.checked = true;
            cx.notify();
        });
        settle_frames(&mut vcx);

        let supports_custom_caption = vcx.update(|window, _| {
            theme::should_render_custom_caption_bar(
                cfg!(target_os = "macos"),
                cfg!(target_os = "windows"),
                window.window_decorations(),
            )
        });
        if !supports_custom_caption {
            return;
        }

        assert!(vcx.debug_bounds("window-caption-title").is_none());
        let file_bounds = vcx
            .debug_bounds("caption-menu-file")
            .expect("file trigger renders");
        let edit_bounds = vcx
            .debug_bounds("caption-menu-edit")
            .expect("edit trigger renders");
        let view_bounds = vcx
            .debug_bounds("caption-menu-view")
            .expect("view trigger renders");

        // Open File, then hover-scrub across Edit and View.
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::File));
        });
        assert!(vcx.debug_bounds("caption-menu-file-new-task").is_some());
        assert!(vcx.debug_bounds("caption-menu-file-quit").is_some());

        vcx.simulate_mouse_move(edit_bounds.center(), None, Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::Edit));
        });
        assert!(vcx.debug_bounds("caption-menu-edit-redo").is_some());

        vcx.simulate_mouse_move(view_bounds.center(), None, Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::View));
        });

        // Back is disabled initially and ignores clicks cleanly.
        let back_btn = vcx
            .debug_bounds("caption-menu-view-back")
            .expect("back item renders");
        vcx.simulate_click(back_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::View));
            assert_eq!(app.section, Section::Studio);
        });

        // View -> Board navigates and closes caption menu.
        let board_btn = vcx
            .debug_bounds("caption-menu-view-board")
            .expect("board item renders");
        vcx.simulate_click(board_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.section, Section::Board);
            assert!(app.caption_menu.is_none());
        });

        // On Board, Toggle Drawer is disabled while Back is enabled and works.
        vcx.simulate_click(view_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        let toggle_drawer_btn = vcx
            .debug_bounds("caption-menu-view-toggle-drawer")
            .expect("toggle drawer item renders");
        vcx.simulate_click(toggle_drawer_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::View));
        });
        let back_btn = vcx
            .debug_bounds("caption-menu-view-back")
            .expect("back item renders");
        vcx.simulate_click(back_btn.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.section, Section::Studio);
            assert!(app.caption_menu.is_none());
        });

        // Active trigger click toggles closed instead of immediately reopening.
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::File));
        });
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(app.caption_menu.is_none());
        });

        // Escape dismisses caption menu and clears saved focus.
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        vcx.simulate_keystrokes("escape");
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(app.caption_menu.is_none());
            assert!(app.caption_menu_saved_focus.is_none());
        });

        // Outside click dismisses caption menu.
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        vcx.simulate_click(point(px(640.), px(420.)), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(app.caption_menu.is_none());
            assert!(app.caption_menu_saved_focus.is_none());
        });

        // Mutual exclusion with Studio Credits popover and modal dialogs.
        let credit_pill = app
            .read_with(&vcx, |app, cx| {
                app.ui
                    .overlays
                    .read(cx)
                    .anchor_bounds("credit-pill-trigger")
            })
            .expect("credit pill trigger measured in Studio");
        vcx.simulate_click(credit_pill.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert!(app.studio.read(cx).has_global_status_popover());
        });
        assert!(vcx.debug_bounds("credit-card").is_some());
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert!(!app.studio.read(cx).has_global_status_popover());
        });
        assert!(vcx.debug_bounds("credit-card").is_none());

        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, cx| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::File));
            assert!(!app.studio.read(cx).has_global_status_popover());
        });

        app.update(&mut vcx, |app, cx| {
            app.open_settings_page(settings::Page::General, cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert!(app.caption_menu.is_none());
        });
        app.update(&mut vcx, |app, cx| {
            app.close_settings(cx);
        });
        settle_frames(&mut vcx);

        // sign_out clears caption menu + saved focus and Screen::Login hides the menu bar.
        let prompt_focus = app.read_with(&vcx, |app, cx| {
            app.studio.read(cx).prompt.read(cx).focus_handle(cx)
        });
        vcx.update(|window, cx| prompt_focus.focus(window, cx));
        settle_frames(&mut vcx);
        vcx.simulate_click(file_bounds.center(), Modifiers::none());
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.caption_menu, Some(CaptionMenu::File));
            assert_eq!(
                app.caption_menu_saved_focus.as_ref(),
                Some(&prompt_focus)
            );
        });
        app.update(&mut vcx, |app, cx| {
            app.sign_out(cx);
        });
        settle_frames(&mut vcx);
        app.read_with(&vcx, |app, _| {
            assert_eq!(app.screen, Screen::Login);
            assert!(app.caption_menu.is_none());
            assert!(app.caption_menu_saved_focus.is_none());
        });
        assert!(vcx.debug_bounds("caption-menu-file").is_none());
        assert!(vcx.debug_bounds("window-caption-title").is_some());
    }
}
