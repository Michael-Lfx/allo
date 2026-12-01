use super::FlowyApp;
use super::settings::Picker;
use crate::prefs::{Accent, Density, ThemeMode};
use flowy_ui as theme;
use gpui::{Context, FontWeight, SharedString, div, prelude::*, px};

impl FlowyApp {
    pub(super) fn touch_font_size(&mut self, cx: &mut Context<'_, Self>) {
        let raw = self.appearance.font_size_field.read(cx).value().to_string();
        let digits: String =
            raw.chars().filter(char::is_ascii_digit).take(2).collect();
        if digits != raw {
            // `set_input_text` queues the value for the next render: installing
            // it here would need a `&mut Window`, which this handler has none of.
            self.set_input_text(
                &self.appearance.font_size_field,
                digits.as_str(),
                cx,
            );
            return;
        }
        let Ok(value) = digits.parse::<u8>() else {
            return;
        };
        if digits.len() < 2 && value < 12 {
            return;
        }
        let clamped = value.clamp(12, 16);
        if clamped != value {
            self.set_input_text(
                &self.appearance.font_size_field,
                clamped.to_string(),
                cx,
            );
        }
        if self.prefs.font_size == clamped {
            return;
        }
        self.prefs.font_size = clamped;
        self.prefs.save(self.store.root());
        let options = Self::theme_options(&self.prefs);
        let dark = self.theme.dark;
        self.ui
            .theme
            .update(cx, |theme, cx| theme.update(options, dark, cx));
        self.theme = self.ui.theme.read(cx).resolved();
        cx.notify();
    }

    pub(super) fn appearance_body(&self, cx: &Context<'_, Self>) -> gpui::Div {
        div()
            .w_full()
            .flex()
            .flex_col()
            .child(self.theme_block(cx))
            .child(
                theme::SettingSection::new("")
                    .top_divider()
                    .child(self.accent_block(cx))
                    .child(self.font_block(cx))
                    .child(self.density_block(cx))
                    .child(self.activity_block(cx))
                    .render(&self.theme),
            )
    }

    pub(super) fn activity_floater(&self) -> impl IntoElement {
        let helper_size = self.theme.helper_size();
        // Position via a full-size non-occluding flex overlay rather than
        // `.absolute().bottom().right()` so window resizes never misalign it.
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .p(px(24.))
            .flex()
            .items_end()
            .justify_end()
            .child(
                div()
                    .id("activity-floater")
                    .w(px(240.))
                    .max_w_full()
                    .p(px(12.))
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.card())
                    .border_1()
                    .border_color(self.theme.modal_border())
                    .shadow_md()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .when(cfg!(test), |card| {
                        card.debug_selector(|| {
                            "activity-floater-bounds".to_owned()
                        })
                    })
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(self.theme.body_size())
                            .line_height(self.theme.control_line_height())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(self.t("look.activity")),
                    )
                    .child(
                        div()
                            .font(theme::ui_font())
                            .text_size(helper_size)
                            .line_height(helper_size * 1.5)
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(self.t("look.idle")),
                    ),
            )
    }

    fn theme_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::SettingSection::new(self.t("look.theme"))
            .description(self.t("look.theme_body"))
            .divided_rows(false)
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(self.theme_card(ThemeMode::Light, cx))
                    .child(self.theme_card(ThemeMode::Dark, cx))
                    .child(self.theme_card(ThemeMode::Auto, cx)),
            )
            .render(&self.theme)
    }

    fn theme_card(
        &self,
        mode: ThemeMode,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let selected = self.prefs.theme == mode;
        let id = SharedString::from(format!("theme-{}", mode.key()));
        let hover_border = self.theme.control_border_hover();
        let hover_bg = self.theme.soft();
        // Omit `Role::RadioButton` and `.aria_toggled(...)` so
        // `accesskit_consumer::is_invocable()` keeps Windows UIA InvokePattern.
        let card = theme::interactive(id, self.t(mode.key()), &self.theme)
            .w(px(108.))
            .h(px(76.))
            .rounded(self.theme.radius_tile())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .bg(if selected {
                self.theme.soft()
            } else {
                self.theme.card()
            })
            .border_1()
            .border_color(if selected {
                self.theme.ink()
            } else {
                self.theme.control_border()
            })
            .when(selected, gpui::Styled::border_2)
            .when(!selected, move |card| {
                card.hover(move |style| {
                    style.border_color(hover_border).bg(hover_bg)
                })
            })
            .child(theme_icon(mode, self.theme))
            .child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.control_line_height())
                    .font_weight(if selected {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(self.theme.ink())
                    .child(self.t(mode.key())),
            )
            .on_click(cx.listener(move |app, _event, window, cx| {
                app.prefs.theme = mode;
                app.settings.picker = Picker::None;
                app.prefs.save(app.store.root());
                app.apply_appearance(window, cx);
                cx.notify();
            }));
        #[cfg(test)]
        let card =
            card.debug_selector(move || format!("appearance-{}", mode.key()));
        card
    }

    fn accent_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let control = theme::anchor_trigger(
            theme::SelectField::new(
                "accent-button",
                self.t("look.accent"),
                self.t(self.prefs.accent.key()),
            )
            .leading(dot(&self.theme, self.prefs.accent))
            .width(px(220.))
            .expanded(self.settings.picker == Picker::Accent)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.settings.picker =
                        if app.settings.picker == Picker::Accent {
                            Picker::None
                        } else {
                            Picker::Accent
                        };
                    cx.notify();
                }),
            ),
            "accent-button",
            &self.ui,
        );
        theme::SettingRow::new(self.t("look.accent"), control)
            .description(self.t("look.accent_body"))
            .render(&self.theme)
    }

    fn font_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::SettingRow::new(
            self.t("look.font"),
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(self.font_field(cx))
                .child(
                    div()
                        .font(theme::ui_font())
                        .text_size(self.theme.body_size())
                        .line_height(self.theme.control_line_height())
                        .text_color(self.theme.muted())
                        .child(self.t("look.unit")),
                ),
        )
        .description(self.t("look.font_body"))
        .render(&self.theme)
    }

    fn font_field(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::TextField::new(
            "font-size",
            self.t("look.font"),
            self.appearance.font_size_field.clone(),
        )
        .render(&self.theme, cx)
        .w(px(76.))
    }

    fn density_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let control = theme::anchor_trigger(
            theme::SelectField::new(
                "density-button",
                self.t("look.density"),
                self.t(self.prefs.density.key()),
            )
            .width(px(220.))
            .expanded(self.settings.picker == Picker::Density)
            .render(
                &self.theme,
                cx.listener(|app, _event, _window, cx| {
                    app.settings.picker =
                        if app.settings.picker == Picker::Density {
                            Picker::None
                        } else {
                            Picker::Density
                        };
                    cx.notify();
                }),
            ),
            "density-button",
            &self.ui,
        );
        theme::SettingRow::new(self.t("look.density"), control)
            .description(self.t("look.density_body"))
            .render(&self.theme)
    }

    fn activity_block(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        theme::SettingRow::new(
            self.t("look.activity"),
            theme::Switch::new(
                "pref-activity",
                self.t("look.activity"),
                self.prefs.activity,
            )
            .render(
                &self.theme,
                cx.listener(|app, _event, window, cx| {
                    app.prefs.activity = !app.prefs.activity;
                    app.prefs.save(app.store.root());
                    app.apply_appearance(window, cx);
                    cx.notify();
                }),
            ),
        )
        .description(self.t("look.activity_body"))
        .render(&self.theme)
    }

    pub(super) fn accent_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut menu = theme::menu(
            "accent-menu",
            self.t("look.accent"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(220.))
        .rounded(self.theme.radius_card())
        .border_color(self.theme.modal_border())
        .p_1()
        .gap(px(2.));
        let hover_bg = self.theme.soft();
        for accent in Accent::ALL {
            let selected = self.prefs.accent == accent;
            let id = SharedString::from(format!("accent-{}", accent.key()));
            menu = menu.child(
                // Keep Role::MenuItem (never MenuItemRadio) so Windows UIA keeps InvokePattern.
                theme::menu_item_with_icon(
                    id,
                    self.t(accent.key()),
                    dot(&self.theme, accent),
                    false,
                    &self.theme,
                    cx.listener(move |app, _event, window, cx| {
                        app.prefs.accent = accent;
                        app.settings.picker = Picker::None;
                        app.prefs.save(app.store.root());
                        app.apply_appearance(window, cx);
                        cx.notify();
                    }),
                )
                .w_full()
                .h(self.theme.control_height(theme::ControlSize::Medium))
                .px(px(10.))
                .rounded(self.theme.radius_control())
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.control_line_height())
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .flex()
                .items_center()
                .gap(px(8.))
                .bg(if selected {
                    self.theme.dock_selected()
                } else {
                    self.theme.card()
                })
                .when(!selected, move |row| {
                    row.hover(move |style| style.bg(hover_bg))
                }),
            );
        }
        menu
    }

    pub(super) fn density_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let mut menu = theme::menu(
            "density-menu",
            self.t("look.density"),
            &self.theme,
            &self.ui,
            cx,
        )
        .w(px(220.))
        .rounded(self.theme.radius_card())
        .border_color(self.theme.modal_border())
        .p_1()
        .gap(px(2.));
        let hover_bg = self.theme.soft();
        for density in Density::ALL {
            let selected = self.prefs.density == density;
            let id = SharedString::from(format!("density-{}", density.key()));
            menu = menu.child(
                // Keep Role::MenuItem (never MenuItemRadio) so Windows UIA keeps InvokePattern.
                theme::menu_item(
                    id,
                    self.t(density.key()),
                    false,
                    &self.theme,
                    cx.listener(move |app, _event, window, cx| {
                        app.prefs.density = density;
                        app.settings.picker = Picker::None;
                        app.prefs.save(app.store.root());
                        app.apply_appearance(window, cx);
                        cx.notify();
                    }),
                )
                .w_full()
                .h(self.theme.control_height(theme::ControlSize::Medium))
                .px(px(10.))
                .rounded(self.theme.radius_control())
                .font(theme::ui_font())
                .text_size(self.theme.body_size())
                .line_height(self.theme.control_line_height())
                .font_weight(if selected {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .flex()
                .items_center()
                .bg(if selected {
                    self.theme.dock_selected()
                } else {
                    self.theme.card()
                })
                .when(!selected, move |row| {
                    row.hover(move |style| style.bg(hover_bg))
                }),
            );
        }
        menu
    }
}

fn dot(theme: &flowy_ui::ResolvedTheme, accent: Accent) -> impl IntoElement {
    div()
        .size(px(8.))
        .flex_none()
        .rounded_full()
        .bg(theme.swatch(accent))
}

fn theme_icon(
    mode: ThemeMode,
    theme: flowy_ui::ResolvedTheme,
) -> gpui::AnyElement {
    let icon = match mode {
        ThemeMode::Light => theme::icons::sun(),
        ThemeMode::Dark => theme::icons::moon(),
        ThemeMode::Auto => theme::icons::monitor(),
    };
    icon.size(px(16.))
        .text_color(theme.ink())
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::ThemeMode;
    use crate::app::{FlowyApp, Screen, SessionStore, settings::Page};
    use flowy_ui::ControlSize;
    use gpui::{
        AppContext as _, Bounds, Entity, Modifiers, TestAppContext,
        VisualTestContext, Window, WindowBounds, WindowOptions, px, size,
    };
    use gpui_kit::test::TestQueryExt as _;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn test_root(tag: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "flowy-appearance-{tag}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        root
    }

    fn open_sized_app(
        cx: &TestAppContext,
        root: &std::path::Path,
        width: f32,
        height: f32,
    ) -> (Entity<FlowyApp>, VisualTestContext) {
        let mut view_slot = None;
        let mut window_slot = None;
        let root = root.to_path_buf();
        cx.update(|cx| {
            let bounds =
                Bounds::centered(None, size(px(width), px(height)), cx);
            let handle = cx
                .open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..WindowOptions::default()
                    },
                    |window, cx| {
                        let entity = cx.new(|cx| {
                            FlowyApp::new(
                                SessionStore::new(root),
                                false,
                                window,
                                cx,
                            )
                        });
                        view_slot = Some(entity.clone());
                        entity
                    },
                )
                .expect("test window opened");
            window_slot = Some(handle);
        });
        let view = view_slot.expect("app entity");
        let handle = window_slot.expect("window handle");
        let vcx = VisualTestContext::from_window(handle.into(), cx);
        (view, vcx)
    }

    fn settle_frames(vcx: &mut VisualTestContext) {
        for _ in 0..80 {
            vcx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = vcx.update(Window::simulate_next_frame);
            vcx.run_until_parked();
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        vcx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[gpui::test]
    fn activity_floater_aligns_bottom_right_across_window_sizes_and_allows_click_through(
        cx: &TestAppContext,
    ) {
        for (w, h, tag) in [(1280., 820., "wide"), (900., 640., "compact")] {
            let root = test_root(tag);
            let (app, mut vcx) = open_sized_app(cx, &root, w, h);
            app.update(&mut vcx, |app, cx| {
                app.screen = Screen::Main;
                app.prefs.activity = true;
                app.open_settings_page(Page::Appearance, cx);
            });
            settle_frames(&mut vcx);

            let vp = vcx.update(|window, _| window.viewport_size());
            let floater = vcx
                .debug_bounds("activity-floater-bounds")
                .expect("activity floater must render");
            assert!(
                (floater.right() - (vp.width - px(24.))).abs() <= px(1.),
                "{tag}: floater right misaligned: {floater:?} vs vp={vp:?}"
            );
            assert!(
                (floater.bottom() - (vp.height - px(24.))).abs() <= px(1.),
                "{tag}: floater bottom misaligned: {floater:?} vs vp={vp:?}"
            );
            assert_eq!(floater.size.width, px(240.));

            // Clicking a control beneath the full-size floater wrapper must succeed.
            let dark_tile = vcx
                .debug_bounds("appearance-look.dark")
                .expect("dark theme tile bounds");
            vcx.simulate_click(dark_tile.center(), Modifiers::none());
            settle_frames(&mut vcx);
            app.read_with(&vcx, |app, _| {
                assert_eq!(app.prefs.theme, ThemeMode::Dark);
                assert!(app.theme.dark);
            });

            drop(app);
            let _ = std::fs::remove_dir_all(root);
        }
    }

    #[gpui::test]
    fn appearance_theme_tiles_use_radius_tile_and_select_fields_align(
        cx: &TestAppContext,
    ) {
        let root = test_root("controls");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        let (accent_label, density_label, expected_h, tile_r) =
            app.update(&mut vcx, |app, cx| {
                app.screen = Screen::Main;
                app.open_settings_page(Page::Appearance, cx);
                (
                    app.t("look.accent"),
                    app.t("look.density"),
                    app.theme.control_height(ControlSize::Medium),
                    app.theme.radius_tile(),
                )
            });
        assert_eq!(tile_r, px(10.));
        settle_frames(&mut vcx);

        for label in [&accent_label, &density_label] {
            let bounds = vcx.update(|window, _| {
                window
                    .find_all_by_label(label)
                    .into_iter()
                    .find(gpui_kit::test::ElementSnapshot::visible)
                    .unwrap_or_else(|| panic!("missing SelectField {label:?}"))
                    .bounds()
            });
            assert_eq!(bounds.size.width, px(220.));
            assert_eq!(bounds.size.height, expected_h);
        }

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
