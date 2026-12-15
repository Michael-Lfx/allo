use super::{Page, Picker};
use crate::app::{
    FlowyApp, Screen, SessionStore,
    state::ActiveDialog,
    test_support::{
        assert_selector_centered, open_sized_app, settle_frames, test_root,
    },
};
use crate::i18n::Locale;
use crate::prefs::ThemeMode;
use flowy_ui::{
    ControlSize, MODAL_VIEWPORT_INSET, ModalSize, SPLIT_MODAL_RAIL_WIDTH,
};
use gpui::{
    AppContext as _, Modifiers, MouseButton, TestAppContext, point, px,
};
use gpui_kit::test::TestQueryExt as _;

#[gpui::test]
fn clicking_settings_nav_link_switches_page(cx: &mut TestAppContext) {
    let root = test_root("nav");
    let (app, cx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    cx.update(|_, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.open_settings_page(Page::General, cx);
        });
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let appearance = cx
        .debug_bounds("settings-nav-settings.appearance")
        .expect("appearance nav link must render with bounds");
    cx.simulate_click(appearance.center(), Modifiers::none());
    cx.run_until_parked();
    cx.read_entity(&app, |app, cx| {
        assert_eq!(app.settings.read(cx).page(), Page::Appearance);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn split_modal_shell_geometry_and_tab_stability_across_all_pages(
    cx: &TestAppContext,
) {
    let root = test_root("split-geometry");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.open_settings_page(Page::General, cx);
    });
    settle_frames(&mut vcx);

    let (radius, vp) = (
        app.read_with(&vcx, |app, _| app.theme.modal_radius()),
        vcx.update(|window, _| window.viewport_size()),
    );
    assert_eq!(radius, px(16.));

    let panel0 = vcx
        .debug_bounds("settings-panel-bounds")
        .expect("settings panel bounds");
    let rail0 = vcx
        .debug_bounds("settings-rail-bounds")
        .expect("settings rail bounds");
    let pane0 = vcx
        .debug_bounds("settings-pane-bounds")
        .expect("settings pane bounds");

    assert!(
        panel0.left() >= MODAL_VIEWPORT_INSET - px(0.5)
            && panel0.right() <= vp.width - MODAL_VIEWPORT_INSET + px(0.5)
            && panel0.top() >= MODAL_VIEWPORT_INSET - px(0.5)
            && panel0.bottom() <= vp.height - MODAL_VIEWPORT_INSET + px(0.5),
        "settings modal must respect 24px viewport inset: {panel0:?}"
    );
    assert!(
        (panel0.center().x - vp.width / 2.).abs() <= px(1.)
            && (panel0.center().y - vp.height / 2.).abs() <= px(1.),
        "settings modal must be centered: {panel0:?} vs {vp:?}"
    );
    assert!(
        (panel0.size.width - ModalSize::Large.max_width()).abs() <= px(1.),
        "settings modal width expected 960px, got {:?}",
        panel0.size.width
    );
    assert!(
        (rail0.size.width - SPLIT_MODAL_RAIL_WIDTH).abs() <= px(1.),
        "settings rail width expected 224px, got {:?}",
        rail0.size.width
    );
    assert!(
        pane0.left() >= rail0.right(),
        "right pane must sit right of rail + v_divider"
    );

    for page in [
        Page::Account,
        Page::Appearance,
        Page::Data,
        Page::LocalEngine,
        Page::About,
    ] {
        app.update(&mut vcx, |app, cx| {
            app.open_settings_page(page, cx);
        });
        settle_frames(&mut vcx);
        let panel = vcx
            .debug_bounds("settings-panel-bounds")
            .expect("panel bounds on tab switch");
        let rail = vcx
            .debug_bounds("settings-rail-bounds")
            .expect("rail bounds on tab switch");
        let pane = vcx
            .debug_bounds("settings-pane-bounds")
            .expect("pane bounds on tab switch");
        for (name, base, cur) in [
            ("panel", panel0, panel),
            ("rail", rail0, rail),
            ("pane", pane0, pane),
        ] {
            assert!(
                (base.origin.x - cur.origin.x).abs() <= px(0.5)
                    && (base.origin.y - cur.origin.y).abs() <= px(0.5)
                    && (base.size.width - cur.size.width).abs() <= px(0.5)
                    && (base.size.height - cur.size.height).abs() <= px(0.5),
                "settings {name} jumped switching to {page:?}: {base:?} -> {cur:?}"
            );
        }
    }

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn settings_search_filters_and_clear_restores_nav_links(cx: &TestAppContext) {
    let root = test_root("search");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (appearance_label, clear_label) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.open_settings_page(Page::General, cx);
        let appearance = app.t(Page::Appearance.key());
        let clear = app.t("library.clear_search");
        let query = app.settings.read(cx).query().clone();
        app.set_input_text(&query, &appearance, cx);
        (appearance, clear)
    });
    let _ = appearance_label;
    settle_frames(&mut vcx);

    assert!(
        vcx.debug_bounds("settings-nav-settings.appearance")
            .is_some()
    );
    assert!(vcx.debug_bounds("settings-nav-settings.data").is_none());
    assert!(vcx.debug_bounds("settings-search-empty").is_none());

    app.update(&mut vcx, |app, cx| {
        let query = app.settings.read(cx).query().clone();
        app.set_input_text(&query, "zzz-no-settings-match", cx);
    });
    settle_frames(&mut vcx);
    assert!(
        vcx.debug_bounds("settings-nav-settings.appearance")
            .is_none()
    );
    assert!(vcx.debug_bounds("settings-search-empty").is_some());

    let clear_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(&clear_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("search clear button visible")
            .bounds()
    });
    vcx.simulate_click(clear_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);

    assert!(vcx.debug_bounds("settings-nav-settings.data").is_some());
    assert!(vcx.debug_bounds("settings-search-empty").is_none());
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn settings_general_select_field_and_language_menu_switch_locale(
    cx: &TestAppContext,
) {
    let root = test_root("language-select");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let (lang_label, expected_h) = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.open_settings_page(Page::General, cx);
        (
            app.t("settings.language"),
            app.theme.control_height(ControlSize::Medium),
        )
    });
    settle_frames(&mut vcx);

    let trigger = vcx.update(|window, _| {
        window
            .find_all_by_label(&lang_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("language SelectField visible")
            .bounds()
    });
    assert_eq!(trigger.size.width, px(220.));
    assert_eq!(trigger.size.height, expected_h);

    vcx.simulate_click(trigger.center(), Modifiers::none());
    settle_frames(&mut vcx);
    assert_eq!(
        app.read_with(&vcx, |app, cx| app.settings.read(cx).picker()),
        Picker::Language
    );

    let de_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label(Locale::De.endonym())
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("de option visible")
            .bounds()
    });
    vcx.simulate_click(de_bounds.center(), Modifiers::none());
    settle_frames(&mut vcx);

    app.read_with(&vcx, |app, cx| {
        assert_eq!(app.prefs.locale, Locale::De);
        assert_eq!(app.settings.read(cx).picker(), Picker::None);
    });
    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn settings_row_title_is_drag_selectable(cx: &TestAppContext) {
    let root = test_root("settings-select-text");
    let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
    let lang_label = app.update(&mut vcx, |app, cx| {
        app.screen = Screen::Main;
        app.open_settings_page(Page::General, cx);
        app.t("settings.language")
    });
    settle_frames(&mut vcx);

    let trigger = vcx.update(|window, _| {
        window
            .find_all_by_label(&lang_label)
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("language SelectField visible")
            .bounds()
    });
    let pane = vcx
        .debug_bounds("settings-pane-bounds")
        .expect("settings pane bounds");
    let y = trigger.center().y;
    let title_left = pane.origin.x + px(24.);
    let start = point(title_left + px(2.), y);
    let end = point(title_left + px(48.), y);
    vcx.simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    vcx.simulate_mouse_move(end, Some(MouseButton::Left), Modifiers::none());
    vcx.simulate_mouse_up(end, MouseButton::Left, Modifiers::none());
    settle_frames(&mut vcx);

    let selected = vcx.update(|window, cx| {
        gpui_kit::base::TextSelection::selected_text(window, cx)
            .trim()
            .to_string()
    });
    assert!(
        !selected.is_empty()
            && (selected == lang_label
                || lang_label.contains(&selected)
                || selected.contains(&lang_label)),
        "expected a drag selection of {lang_label:?}, got {selected:?}"
    );
    drop(app);
    let _ = std::fs::remove_dir_all(root);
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

#[gpui::test]
fn invite_modal_centers_with_24px_inset_and_compact_width(
    cx: &mut TestAppContext,
) {
    let root = test_root("invite-modal");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.active_dialog = ActiveDialog::Invite;
            cx.notify();
        });
    });
    settle_frames(vcx);
    assert_selector_centered(
        vcx,
        "invite-card",
        ModalSize::Compact.max_width(),
    );

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}

#[gpui::test]
fn settings_and_invite_open_followed_by_close_or_sign_out_never_reopens_dialog(
    cx: &mut TestAppContext,
) {
    let root = test_root("settings-invite-deferred-clobber");
    let (app, vcx) = cx.add_window_view(|window, cx| {
        FlowyApp::new(SessionStore::new(root.clone()), false, window, cx)
    });
    vcx.run_until_parked();

    // 1. Opening Settings and immediately closing it in the same turn must not
    //    re-open Settings when GPUI flushes deferred entity events.
    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.screen = Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            app.open_settings_page(Page::General, cx);
            assert_eq!(app.active_dialog, ActiveDialog::Settings);
            app.close_settings(cx);
            assert_eq!(app.active_dialog, ActiveDialog::None);
        });
    });
    vcx.run_until_parked();
    vcx.read_entity(&app, |app, _| {
        assert_eq!(
            app.active_dialog,
            ActiveDialog::None,
            "deferred SettingsEvent must not re-open Settings after close"
        );
    });

    // 2. Receiving an invite deep-link and immediately signing out in the same
    //    turn must leave Screen::Login with ActiveDialog::None.
    vcx.update(|_window, cx| {
        app.update(cx, |app, cx| {
            app.receive_invite_code("RACE123".into(), cx);
            assert_eq!(app.active_dialog, ActiveDialog::Invite);
            app.sign_out(cx);
        });
    });
    vcx.run_until_parked();
    vcx.read_entity(&app, |app, _| {
        assert_eq!(app.screen, Screen::Login);
        assert_eq!(
            app.active_dialog,
            ActiveDialog::None,
            "deferred SettingsEvent must not re-open Invite onto Screen::Login"
        );
    });

    drop(app);
    let _ = std::fs::remove_dir_all(root);
}
