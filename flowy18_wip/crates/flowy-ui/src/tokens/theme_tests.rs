mod tests {
    use super::super::*;
    fn contrast(a: Rgba, b: Rgba) -> f32 {
        let (a, b) = (relative_luminance(a), relative_luminance(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }
    fn composite_over(fg: Rgba, bg: Rgba) -> Rgba {
        let a = fg.a.clamp(0.0, 1.0);
        let inv = 1.0 - a;
        Rgba {
            r: fg.r.mul_add(a, bg.r * inv),
            g: fg.g.mul_add(a, bg.g * inv),
            b: fg.b.mul_add(a, bg.b * inv),
            a: 1.0,
        }
    }
    #[test]
    fn actual_color_pairs_are_readable_in_all_modes_and_accents() {
        for dark in [false, true] {
            for accent in Accent::ALL {
                let t = ResolvedTheme::resolve(
                    ThemeOptions {
                        accent,
                        ..ThemeOptions::default()
                    },
                    dark,
                );
                for v in [
                    ControlVariant::Primary,
                    ControlVariant::Secondary,
                    ControlVariant::Ghost,
                    ControlVariant::Danger,
                ] {
                    let c = t.control_colors(v);
                    for (surface_name, surface) in
                        [("card", t.card()), ("canvas", t.canvas())]
                    {
                        let resting_bg = composite_over(c.background, surface);
                        assert!(
                            contrast(c.foreground, resting_bg) >= 4.5,
                            "resting {v:?} {accent:?} dark={dark} on {surface_name}"
                        );
                        let hover_bg = composite_over(c.hover, surface);
                        assert!(
                            contrast(c.foreground, hover_bg) >= 4.5,
                            "hover {v:?} {accent:?} dark={dark} on {surface_name}"
                        );
                    }
                }
                assert!(
                    contrast(t.accent(), t.on_accent()) >= 4.5,
                    "accent {accent:?}"
                );
                for bg in [t.canvas(), t.user_bubble()] {
                    assert!(
                        contrast(t.message_ink(), bg) >= contrast(t.ink(), bg)
                    );
                }
                for bg in [t.card(), t.canvas(), t.dock(), t.soft()] {
                    assert!(
                        contrast(t.muted(), bg) >= if dark { 4.5 } else { 6.5 }
                    );
                    assert!(contrast(t.status_active(), bg) >= 4.5);
                    assert!(
                        contrast(
                            t.status_active(),
                            composite_over(t.status_active_bg(), bg),
                        ) >= 4.5
                    );
                    assert!(contrast(t.focus_ring(), bg) >= 3.);
                    assert!(contrast(t.border_strong(), bg) >= 3.);
                    assert!(contrast(t.file_kind_pdf(), bg) >= 4.5);
                    assert!(contrast(t.file_kind_markdown(), bg) >= 4.5);
                }
                assert!(contrast(t.composer_muted(), t.composer()) >= 4.5);
                assert!(
                    contrast(
                        t.notification_badge_fg(),
                        t.notification_badge_bg()
                    ) >= 4.5,
                    "notification badge dark={dark} must meet WCAG AA"
                );
            }
        }
    }
    #[test]
    fn neutral_interactions_are_distinct_and_readable_in_both_modes() {
        for dark in [false, true] {
            let theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            assert_eq!(theme.dock_hover(), theme.hover_bg());
            assert_eq!(theme.account_menu_hover(), theme.hover_bg());
            assert_eq!(theme.tab_selected_bg(), theme.selected_bg());
            assert_eq!(theme.dock_selected(), theme.selected_bg());
            assert_eq!(theme.library_selected(), theme.selected_bg());
            assert_ne!(theme.hover_bg(), theme.selected_bg());
            assert_ne!(theme.hover_bg(), theme.soft());
            for surface in
                [theme.canvas(), theme.card(), theme.dock(), theme.soft()]
            {
                let hover = composite_over(theme.hover_bg(), surface);
                let selected = composite_over(theme.selected_bg(), surface);
                let pressed = composite_over(theme.pressed_bg(), surface);
                assert!(contrast(theme.selected_ink(), selected) >= 4.5);
                assert!(contrast(theme.ink(), hover) >= 4.5);
                assert!(contrast(theme.ink(), pressed) >= 4.5);
                assert!(contrast(theme.tab_idle(), surface) >= 4.5);
                assert!(
                    contrast(
                        theme.status_verified(),
                        composite_over(theme.status_verified_bg(), surface)
                    ) >= 4.5
                );
                assert!(
                    contrast(
                        theme.status_attention(),
                        composite_over(theme.status_attention_bg(), surface)
                    ) >= 4.5
                );
                for (before, after) in
                    [(surface, hover), (hover, selected), (selected, pressed)]
                {
                    assert!(if dark {
                        after.r > before.r
                    } else {
                        after.r < before.r
                    });
                }
            }

            for variant in [ControlVariant::Secondary, ControlVariant::Ghost] {
                assert_eq!(
                    theme.control_colors(variant).hover,
                    theme.hover_bg()
                );
            }
        }
    }

    #[test]
    fn primary_and_danger_controls_have_visible_hover_feedback() {
        for dark in [false, true] {
            let theme = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            for variant in [
                ControlVariant::Primary,
                ControlVariant::Secondary,
                ControlVariant::Ghost,
                ControlVariant::Danger,
            ] {
                let colors = theme.control_colors(variant);
                assert_ne!(colors.hover, colors.background);
            }
            for variant in [ControlVariant::Secondary, ControlVariant::Danger] {
                let colors = theme.control_colors(variant);
                assert_ne!(colors.hover_border, colors.border);
            }
        }
    }

    #[test]
    fn primary_and_outline_controls_follow_monochrome_contract_in_both_themes()
    {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                accent: Accent::Default,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                accent: Accent::Default,
                ..ThemeOptions::default()
            },
            false,
        );

        let light_primary = light.control_colors(ControlVariant::Primary);
        assert_eq!(light_primary.background, rgb(0x0020_2631));
        assert_eq!(light_primary.foreground, rgb(0x00fc_fcfc));
        assert_eq!(light_primary.border, rgb(0x0020_2631));
        assert_eq!(light_primary.hover, rgb(0x0020_2631).opacity(0.88));
        assert_eq!(light_primary.hover_border, rgb(0x0020_2631).opacity(0.88));

        let dark_primary = dark.control_colors(ControlVariant::Primary);
        assert_eq!(dark_primary.background, rgb(0x00ee_eeee));
        assert_eq!(dark_primary.foreground, rgb(0x0018_1818));
        assert_eq!(dark_primary.border, rgb(0x00ee_eeee));
        assert_eq!(dark_primary.hover, rgb(0x00ee_eeee).opacity(0.88));
        assert_eq!(dark_primary.hover_border, rgb(0x00ee_eeee).opacity(0.88));

        for theme in [light, dark] {
            let secondary = theme.control_colors(ControlVariant::Secondary);
            assert!(secondary.background.a.abs() < f32::EPSILON);
            assert_eq!(secondary.foreground, theme.ink());
            assert_eq!(secondary.border, theme.control_border());
            assert_eq!(secondary.hover_border, theme.control_border_hover());

            let danger = theme.control_colors(ControlVariant::Danger);
            assert!(danger.background.a.abs() < f32::EPSILON);
            assert_eq!(danger.foreground, theme.danger());
            assert_eq!(danger.hover_border, theme.danger());

            let ghost = theme.control_colors(ControlVariant::Ghost);
            assert!(ghost.background.a.abs() < f32::EPSILON);
            assert_eq!(ghost.foreground, theme.ink());
            assert!(ghost.border.a.abs() < f32::EPSILON);
            assert!(ghost.hover_border.a.abs() < f32::EPSILON);
        }

        for is_dark in [false, true] {
            for accent in Accent::ALL {
                let theme = ResolvedTheme::resolve(
                    ThemeOptions {
                        accent,
                        ..ThemeOptions::default()
                    },
                    is_dark,
                );
                let primary = theme.control_colors(ControlVariant::Primary);
                assert_eq!(primary.background, theme.fill());
                assert_eq!(primary.foreground, theme.on_fill());
                assert_eq!(primary.border, theme.fill());
                assert!(
                    contrast(primary.foreground, primary.background) >= 4.5,
                    "Primary {accent:?} dark={is_dark} must meet WCAG AA"
                );
            }
            let blue = ResolvedTheme::resolve(
                ThemeOptions {
                    accent: Accent::Blue,
                    ..ThemeOptions::default()
                },
                is_dark,
            );
            assert_eq!(blue.accent(), rgb(0x002e_68f5));
            assert_eq!(blue.fill(), rgb(0x002e_68f5));
            assert_eq!(blue.swatch(Accent::Blue), rgb(0x002e_68f5));

            assert!(
                contrast(blue.library_on_file(), blue.library_document())
                    >= 4.5
            );
            assert!(
                contrast(blue.library_on_file(), blue.library_website()) >= 4.5
            );
        }
    }

    #[test]
    fn control_padding_matches_design_ladder_and_scales_with_density() {
        for (density, expected) in [
            (Density::Compact, [px(10.), px(12.), px(16.)]),
            (Density::Regular, [px(12.), px(14.), px(18.)]),
            (Density::Comfortable, [px(14.), px(16.), px(20.)]),
        ] {
            let theme = ResolvedTheme::resolve(
                ThemeOptions {
                    density,
                    ..ThemeOptions::default()
                },
                false,
            );
            assert_eq!(theme.control_padding(ControlSize::Small), expected[0]);
            assert_eq!(theme.control_padding(ControlSize::Medium), expected[1]);
            assert_eq!(theme.control_padding(ControlSize::Large), expected[2]);
        }
    }

    #[test]
    fn window_snapshots_do_not_share_mutable_state() {
        let light = ThemeState::new(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            true,
        );
        let dark = ThemeState::new(
            ThemeOptions {
                mode: ThemeMode::Dark,
                accent: Accent::Orange,
                ..ThemeOptions::default()
            },
            false,
        );
        assert!(!light.resolved().dark);
        assert!(dark.resolved().dark);
        assert_ne!(light.resolved().ink(), dark.resolved().ink());
    }
    #[test]
    fn auto_and_explicit_modes_resolve_before_render() {
        for system in [false, true] {
            assert_eq!(
                ResolvedTheme::resolve(ThemeOptions::default(), system).dark,
                system
            );
            assert!(
                !ResolvedTheme::resolve(
                    ThemeOptions {
                        mode: ThemeMode::Light,
                        ..ThemeOptions::default()
                    },
                    system
                )
                .dark
            );
            assert!(
                ResolvedTheme::resolve(
                    ThemeOptions {
                        mode: ThemeMode::Dark,
                        ..ThemeOptions::default()
                    },
                    system
                )
                .dark
            );
        }
    }

    #[test]
    fn botanical_viz_ink_tokens_meet_wcag_aa_on_card_and_canvas() {
        for dark in [false, true] {
            let t = ResolvedTheme::resolve(ThemeOptions::default(), dark);
            let ink_pairs = [
                ("viz_blue_ink", t.viz_blue_ink()),
                ("viz_teal_ink", t.viz_teal_ink()),
                ("viz_green_ink", t.viz_green_ink()),
                ("viz_purple_ink", t.viz_purple_ink()),
                ("viz_warn_ink", t.viz_warn_ink()),
                ("viz_danger_ink", t.viz_danger_ink()),
            ];
            for (name, ink) in ink_pairs {
                for (surface_name, surface) in
                    [("card", t.card()), ("canvas", t.canvas())]
                {
                    let ratio = contrast(ink, surface);
                    assert!(
                        ratio >= 4.5,
                        "{name} dark={dark} on {surface_name} contrast={ratio:.2} < 4.5"
                    );
                }
            }
            assert!(contrast(t.viz_ctx_normal(), t.card()) >= 4.5);
            assert!(contrast(t.viz_ctx_normal(), t.canvas()) >= 4.5);
        }

        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        assert_eq!(light.viz_blue(), rgb(0x0069_8cc7));
        assert_eq!(dark.viz_blue(), rgb(0x007e_a2d9));
        assert_eq!(light.viz_teal(), rgb(0x004e_9ba2));
        assert_eq!(dark.viz_teal(), rgb(0x006c_b4ba));
        assert_eq!(light.viz_green(), rgb(0x005e_9662));
        assert_eq!(dark.viz_green(), rgb(0x0074_b078));
        assert_eq!(light.viz_purple(), rgb(0x00a1_7cb9));
        assert_eq!(dark.viz_purple(), rgb(0x00b8_96cc));
        assert_eq!(light.viz_warn(), rgb(0x00b8_8022));
        assert_eq!(dark.viz_warn(), rgb(0x00d4_a24c));
        assert_eq!(light.viz_danger(), rgb(0x00cf_5e3a));
        assert_eq!(dark.viz_danger(), rgb(0x00df_7a5e));
        assert_eq!(light.viz_fawn(), rgb(0x00b0_7f77));
        assert_eq!(dark.viz_fawn(), rgb(0x00c9_9b93));

        assert!((light.viz_blue_bg().a - 0.11).abs() < 0.001);
        assert!((dark.viz_blue_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_teal_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_teal_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_green_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_green_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_warn_bg().a - 0.10).abs() < 0.001);
        assert!((dark.viz_warn_bg().a - 0.13).abs() < 0.001);
        assert!((light.viz_danger_bg().a - 0.08).abs() < 0.001);
        assert!((dark.viz_danger_bg().a - 0.13).abs() < 0.001);
    }

    #[test]
    fn viz_neutral_ramp_and_heatmaps_match_steps_and_clamp_bounds() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        let expected_light_ramp = [
            rgb(0x0030_3030),
            rgb(0x0057_5757),
            rgb(0x0073_7373),
            rgb(0x0093_9393),
            rgb(0x00b4_b4b4),
        ];
        let expected_dark_ramp = [
            rgb(0x00de_dede),
            rgb(0x00b9_b9b9),
            rgb(0x0092_9292),
            rgb(0x0071_7171),
            rgb(0x0055_5555),
        ];
        for (rank, expected) in expected_light_ramp.into_iter().enumerate() {
            assert_eq!(light.viz_neutral_ramp(rank), expected);
        }
        for (rank, expected) in expected_dark_ramp.into_iter().enumerate() {
            assert_eq!(dark.viz_neutral_ramp(rank), expected);
        }
        assert_eq!(light.viz_neutral_ramp(5), light.viz_neutral_ramp(4));
        assert_eq!(light.viz_neutral_ramp(99), light.viz_neutral_ramp(4));
        assert_eq!(
            light.viz_neutral_ramp(usize::MAX),
            light.viz_neutral_ramp(4)
        );
        assert_eq!(dark.viz_neutral_ramp(5), dark.viz_neutral_ramp(4));
        assert_eq!(dark.viz_neutral_ramp(99), dark.viz_neutral_ramp(4));
        assert_eq!(dark.viz_neutral_ramp(usize::MAX), dark.viz_neutral_ramp(4));

        let expected_light_blue = [
            rgb(0x00f0_f0f0),
            rgb(0x00db_e5f3),
            rgb(0x00b6_cae6),
            rgb(0x008c_aad7),
            rgb(0x005f_82bc),
        ];
        let expected_light_green = [
            rgb(0x00f0_f0f0),
            rgb(0x00dc_ead9),
            rgb(0x00b4_d2b2),
            rgb(0x0086_b385),
            rgb(0x0055_8858),
        ];
        for (level, (blue, green)) in expected_light_blue
            .into_iter()
            .zip(expected_light_green)
            .enumerate()
        {
            let lvl = level as u8;
            assert_eq!(light.heatmap_blue(lvl), blue);
            assert_eq!(light.heatmap_green(lvl), green);
        }
        assert_eq!(light.heatmap_blue(5), light.heatmap_blue(4));
        assert_eq!(light.heatmap_blue(99), light.heatmap_blue(4));
        assert_eq!(light.heatmap_green(5), light.heatmap_green(4));
        assert_eq!(light.heatmap_green(99), light.heatmap_green(4));

        assert_eq!(dark.heatmap_blue(0), rgb(0x00ee_eeee).opacity(0.055));
        assert_eq!(dark.heatmap_green(0), rgb(0x00ee_eeee).opacity(0.055));
        for (level, alpha) in [(1_u8, 0.22), (2, 0.44), (3, 0.68), (4, 1.0)] {
            assert_eq!(
                dark.heatmap_blue(level),
                dark.viz_blue().opacity(alpha)
            );
            assert_eq!(
                dark.heatmap_green(level),
                dark.viz_green().opacity(alpha)
            );
        }
        assert_eq!(dark.heatmap_blue(4), dark.viz_blue());
        assert_eq!(dark.heatmap_green(4), dark.viz_green());
        assert_eq!(dark.heatmap_blue(99), dark.heatmap_blue(4));
        assert_eq!(dark.heatmap_blue(u8::MAX), dark.heatmap_blue(4));
        assert_eq!(dark.heatmap_green(99), dark.heatmap_green(4));
        assert_eq!(dark.heatmap_green(u8::MAX), dark.heatmap_green(4));
    }

    #[test]
    fn readable_on_fill_switches_at_wcag_luminance_threshold() {
        let dark_ink = rgb(0x0020_2020);
        let neutral_white = rgb(0x00fc_fcfc);
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        for light_surface in [
            light.card(),
            light.canvas(),
            light.viz_blue(),
            light.viz_green(),
            rgb(0x00ff_ffff),
            rgb(0x0076_7676),
        ] {
            assert_eq!(
                ResolvedTheme::readable_on_fill(light_surface),
                dark_ink
            );
        }

        for dark_fill in [
            dark.card(),
            dark.canvas(),
            light.ink(),
            light.viz_purple_ink(),
            rgb(0x0000_0000),
            rgb(0x0075_7575),
        ] {
            assert_eq!(
                ResolvedTheme::readable_on_fill(dark_fill),
                neutral_white
            );
        }

        // Out-of-range channel floats clamp safely without NaN flip.
        assert_eq!(
            ResolvedTheme::readable_on_fill(Rgba {
                r: -0.5,
                g: -0.5,
                b: -0.5,
                a: 1.0,
            }),
            neutral_white
        );
        assert_eq!(
            ResolvedTheme::readable_on_fill(Rgba {
                r: 1.5,
                g: 1.5,
                b: 1.5,
                a: 1.0,
            }),
            dark_ink
        );
    }
}

mod window_tests {
    use super::super::*;
    use gpui::{
        AppContext, Entity, IntoElement, Render, Styled, Subscription,
        TestAppContext, Window, div,
    };
    struct WindowTheme {
        theme: Entity<ThemeState>,
        _subscription: Subscription,
    }
    impl Render for WindowTheme {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            div()
                .size_full()
                .bg(self.theme.read(cx).resolved().canvas())
        }
    }
    #[gpui::test]
    fn changing_one_window_theme_does_not_recolor_another(
        cx: &mut TestAppContext,
    ) {
        let make = |dark: bool, cx: &mut Context<'_, WindowTheme>| {
            let theme =
                cx.new(|_| ThemeState::new(ThemeOptions::default(), dark));
            let subscription = cx.observe(&theme, |_, _, cx| cx.notify());
            WindowTheme {
                theme,
                _subscription: subscription,
            }
        };
        let (first, first_cx) = cx.add_window_view(|_, cx| make(false, cx));
        first_cx.update(|window, cx| window.draw(cx).clear(cx));
        let first_theme =
            first_cx.read_entity(&first, |view, _| view.theme.clone());
        let _ = first_cx;
        let (second, second_cx) = cx.add_window_view(|_, cx| make(true, cx));
        second_cx.update(|window, cx| window.draw(cx).clear(cx));
        second_cx.update(|_, cx| {
            first_theme.update(cx, |theme, cx| {
                theme.update(
                    ThemeOptions {
                        mode: ThemeMode::Dark,
                        accent: Accent::Orange,
                        ..ThemeOptions::default()
                    },
                    false,
                    cx,
                );
            });
            assert_eq!(
                first_theme.read(cx).resolved().options.accent,
                Accent::Orange
            );
        });
        second_cx.read_entity(&second, |view, cx| {
            let theme = view.theme.read(cx).resolved();
            assert!(theme.dark);
            assert_eq!(theme.options.accent, Accent::Default);
        });
    }
}

mod reference_tests {
    use super::super::*;
    use gpui::rgb;

    #[test]
    fn library_tabs_match_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.tab_idle(), rgb(0x005e_6671));
        assert_eq!(light.tab_selected(), light.ink());
        assert_eq!(light.tab_selected_bg(), light.ink().opacity(0.08));
        assert_eq!(light.toolbar_icon(), rgb(0x0058_606b));
        assert_ne!(light.tab_selected(), light.tab_idle());
    }

    #[test]
    fn library_item_hover_matches_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.library_selected(), light.ink().opacity(0.08));

        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(dark.library_selected(), rgb(0x0031_3131));
    }

    #[test]
    fn dock_navigation_surfaces_match_the_reference() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.card(), rgb(0x00fa_fbfd));
        assert_eq!(light.account_menu_surface(), light.card());
        assert_eq!(light.pill_surface(), light.card());
        assert_eq!(light.soft(), rgb(0x00ec_eff3));
        for surface in
            [light.canvas(), light.card(), light.dock(), light.soft()]
        {
            assert!(surface.b - surface.r <= 7.1 / 255.);
        }
        assert_eq!(light.dock(), rgb(0x00f2_f4f7));
        assert_eq!(light.dock_selected(), light.ink().opacity(0.08));
        assert_eq!(light.dock_hover(), light.ink().opacity(0.05));
        assert_ne!(light.dock_selected(), light.dock_hover());
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(dark.dock_selected(), dark.dock());
        assert_ne!(dark.dock_hover(), dark.dock());
    }

    #[test]
    fn super_agent_semantic_tokens_adapt_across_light_and_dark() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(light.assistant_badge_bg(), dark.assistant_badge_bg());
        assert_ne!(light.pill_surface(), dark.pill_surface());
        assert!(
            light.status_active_bg().a > 0.05
                && light.status_active_bg().a < 0.25
        );
        assert!(dark.status_active_bg().a > light.status_active_bg().a);
        assert!(
            light.status_verified_bg().a > 0.05
                && light.status_verified_bg().a < 0.25
        );
        assert!(
            light.status_attention_bg().a > 0.05
                && light.status_attention_bg().a < 0.25
        );
        assert!(light.danger_bg().a > 0.05 && light.danger_bg().a < 0.25);
    }

    #[test]
    fn file_kind_pdf_and_markdown_have_distinct_dual_theme_tokens() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_eq!(light.file_kind_pdf(), rgb(0x00b9_1c1c));
        assert_eq!(dark.file_kind_pdf(), rgb(0x00f8_7171));
        assert_ne!(light.file_kind_pdf(), dark.file_kind_pdf());

        assert_eq!(light.file_kind_markdown(), rgb(0x000e_7490));
        assert_eq!(dark.file_kind_markdown(), rgb(0x0022_d3ee));
        assert_ne!(light.file_kind_markdown(), dark.file_kind_markdown());

        for theme in [light, dark] {
            let palette = [
                theme.file_kind_sheet(),
                theme.file_kind_slides(),
                theme.file_kind_doc(),
                theme.file_kind_pdf(),
                theme.file_kind_markdown(),
                theme.file_kind_code(),
            ];
            for (idx, color) in palette.iter().enumerate() {
                for other in palette.iter().skip(idx + 1) {
                    assert_ne!(color, other);
                }
            }
        }
    }

    #[test]
    fn scrollbar_thumb_tokens_adapt_across_themes_and_states() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );
        assert_ne!(light.scrollbar_thumb(), dark.scrollbar_thumb());
        assert_ne!(light.scrollbar_thumb_hover(), dark.scrollbar_thumb_hover());
        for theme in [light, dark] {
            assert!(theme.scrollbar_thumb().a > 0.1);
            assert!(
                theme.scrollbar_thumb().a < theme.scrollbar_thumb_hover().a
            );
            assert!(
                theme.scrollbar_thumb_hover().a
                    < theme.scrollbar_thumb_active().a
            );
        }
    }

    #[test]
    fn unified_tokens_radii_strokes_type_scale_and_surface_palette() {
        let light = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Light,
                ..ThemeOptions::default()
            },
            false,
        );
        let dark = ResolvedTheme::resolve(
            ThemeOptions {
                mode: ThemeMode::Dark,
                ..ThemeOptions::default()
            },
            false,
        );

        assert_eq!(light.accent(), light.ink());
        assert_eq!(dark.accent(), dark.ink());
        assert_eq!(light.on_accent(), light.on_ink());
        assert_eq!(dark.on_accent(), dark.on_ink());
        assert_eq!(light.auth_accent(), light.fill());
        assert_eq!(dark.auth_accent(), dark.fill());
        assert_eq!(light.auth_on_accent(), light.on_fill());
        assert_eq!(dark.auth_on_accent(), dark.on_fill());
        assert_eq!(light.starter_ink(), light.ink());
        assert_eq!(dark.starter_ink(), dark.ink());
        assert_eq!(light.focus_ring(), rgb(0x0048_4848));
        assert_eq!(dark.focus_ring(), rgb(0x00ce_cece));
        assert_eq!(light.status_active(), rgb(0x003f_434a));
        assert_eq!(dark.status_active(), rgb(0x00c8_cacf));
        assert_eq!(light.danger(), rgb(0x009f_2d2d));
        assert_eq!(dark.danger(), rgb(0x00f6_7e7e));

        for theme in [light, dark] {
            assert_eq!(theme.radius_control(), px(8.));
            assert_eq!(theme.radius_tile(), px(10.));
            assert_eq!(theme.radius_card(), px(12.));
            assert_eq!(theme.modal_radius(), px(16.));
            assert_eq!(theme.radius_composer(), px(20.));
            assert_eq!(theme.radius_pill(), px(999.));

            assert_eq!(theme.control_height(ControlSize::Small), px(28.));
            assert_eq!(theme.control_height(ControlSize::Medium), px(32.));
            assert_eq!(theme.control_height(ControlSize::Large), px(36.));

            assert_eq!(
                theme.control_text_size(ControlSize::Small),
                theme.helper_size()
            );
            assert_eq!(
                theme.control_text_size(ControlSize::Medium),
                theme.body_size()
            );
            assert_eq!(
                theme.control_text_size(ControlSize::Large),
                theme.body_size()
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Small),
                px(18.)
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Medium),
                px(20.)
            );
            assert_eq!(
                theme.control_line_height_for(ControlSize::Large),
                px(20.)
            );

            assert_eq!(theme.control_line_height(), px(20.));
            assert_eq!(theme.multiline_line_height(), px(21.));
            assert_eq!(theme.page_title_size(), px(20.));
            assert_eq!(theme.section_title_size(), px(15.));
            assert_eq!(theme.helper_size(), px(12.));

            assert!(theme.hairline().a < theme.control_border().a);
            assert!(theme.control_border().a < theme.control_border_hover().a);
            assert!(theme.modal_border().a >= 0.09);

            assert_eq!(
                theme.canvas(),
                if theme.dark {
                    rgb(0x0018_1818)
                } else {
                    rgb(0x00f8_f9fb)
                }
            );
            assert_eq!(theme.user_bubble(), theme.soft());
            assert_eq!(theme.output_soft(), theme.soft());
            for color in [
                theme.canvas(),
                theme.dock(),
                theme.card(),
                theme.soft(),
                theme.ink(),
                theme.muted(),
                theme.line(),
                theme.tab_idle(),
            ] {
                if theme.dark {
                    assert_eq!(color.r, color.g);
                    assert_eq!(color.g, color.b);
                } else {
                    assert!(color.r < color.g && color.g < color.b);
                }
            }
            let pure_black = rgb(0x0000_0000);
            let pure_white = rgb(0x00ff_ffff);
            for color in [
                theme.card(),
                theme.ink(),
                theme.on_ink(),
                theme.on_accent(),
                theme.on_fill(),
                theme.pill_surface(),
            ] {
                assert_ne!(color, pure_black);
                assert_ne!(color, pure_white);
            }
        }

        assert!((dark.scrim().a - 0.68).abs() < 0.001);
        assert!((light.scrim().a - 0.30).abs() < 0.001);
        assert!((dark.scrim_over_blur().a - 0.46).abs() < 0.001);
        assert!((light.scrim_over_blur().a - 0.20).abs() < 0.001);
        assert_ne!(dark.scrim_over_blur().opacity(1.0), rgb(0x0000_0000));
    }
}
