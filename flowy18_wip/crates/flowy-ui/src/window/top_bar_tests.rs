use super::*;
use crate::{ThemeMode, ThemeOptions};
use gpui::{
    Context, Modifiers, Render, TestAppContext, VisualTestContext, accesskit,
    size,
};
use gpui_kit::test::TestQueryExt as _;
use std::cell::RefCell;
use std::rc::Rc;

#[test]
fn top_bar_control_height_respects_density_and_32px_ceiling() {
    for font_size in 12..=16_u8 {
        for density in Density::ALL {
            let theme = ResolvedTheme::resolve(
                ThemeOptions {
                    density,
                    font_size,
                    ..ThemeOptions::default()
                },
                false,
            );
            let h = top_bar_control_height(&theme);
            assert!(
                h <= px(32.0),
                "control height {h:?} exceeds 32px for density={density:?}, font_size={font_size}"
            );
            assert!(
                h >= px(28.0),
                "control height {h:?} below 28px floor for density={density:?}, font_size={font_size}"
            );
        }
    }

    let compact = ResolvedTheme::resolve(
        ThemeOptions {
            density: Density::Compact,
            font_size: 14,
            ..ThemeOptions::default()
        },
        false,
    );
    let regular = ResolvedTheme::resolve(
        ThemeOptions {
            density: Density::Regular,
            font_size: 14,
            ..ThemeOptions::default()
        },
        false,
    );
    let comfortable = ResolvedTheme::resolve(
        ThemeOptions {
            density: Density::Comfortable,
            font_size: 14,
            ..ThemeOptions::default()
        },
        false,
    );
    assert_eq!(top_bar_control_height(&compact), px(28.0));
    assert_eq!(top_bar_control_height(&regular), px(30.0));
    assert_eq!(top_bar_control_height(&comfortable), px(32.0));
}

#[gpui::test]
fn top_bar_height_is_44px_and_tabs_and_nav_behave_as_specified(
    cx: &mut TestAppContext,
) {
    struct TopBarHarness {
        theme: ResolvedTheme,
        active_tab: SharedString,
        compact: bool,
        scroll_handle: ScrollHandle,
        events: Rc<RefCell<Vec<String>>>,
        nav_commands: Rc<RefCell<Vec<ShellNavCommand>>>,
        nav_state: ShellNavState,
    }

    impl Render for TopBarHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let events_sel_pin = Rc::clone(&self.events);
            let events_sel_dyn = Rc::clone(&self.events);
            let events_close_dyn = Rc::clone(&self.events);
            let events_add = Rc::clone(&self.events);
            let commands = Rc::clone(&self.nav_commands);

            let pinned_tab = TopBarTab::new("tab-pin", "Pinned")
                .pinned(true)
                .active(self.active_tab == "tab-pin")
                .compact(self.compact)
                .icon(icons::folder())
                .badge("3")
                .attention_dot(true)
                .on_select(move |_, _, _| {
                    events_sel_pin.borrow_mut().push("select:pin".into());
                })
                .on_close("Close Pinned", {
                    let events = Rc::clone(&self.events);
                    move |_, _, _| {
                        events.borrow_mut().push("close:pin".into());
                    }
                });

            let dynamic_tab = TopBarTab::new("tab-dyn", "Dynamic")
                .pinned(false)
                .active(self.active_tab == "tab-dyn")
                .icon(icons::file_text())
                .on_select(move |_, _, _| {
                    events_sel_dyn.borrow_mut().push("select:dyn".into());
                })
                .on_close("Close Dynamic", move |_, _, _| {
                    events_close_dyn.borrow_mut().push("close:dyn".into());
                });

            let strip = TopBarTabStrip::new("test-tabs", "Open tabs")
                .scroll_a11y_label("Tab strip scroll area")
                .track_scroll(&self.scroll_handle)
                .tabs([pinned_tab, dynamic_tab])
                .on_add("add-tab", "Add tab", move |_, _, _| {
                    events_add.borrow_mut().push("add".into());
                });

            let nav = shell_nav_controls(
                self.nav_state,
                ShellNavLabels {
                    toggle_dock: "Toggle dock".into(),
                    search: "Search".into(),
                    back: "Back".into(),
                    forward: "Forward".into(),
                },
                &self.theme,
                move |cmd, _, _| {
                    commands.borrow_mut().push(cmd);
                },
            );

            let bar = TopBar::new("main-top-bar")
                .surface(TopBarSurface::Canvas)
                .leading(nav)
                .center(strip.theme(self.theme))
                .trailing(top_bar_badge("42", &self.theme))
                .theme(self.theme)
                .debug_selector("top-bar-root");

            let _ = cx;
            div().id("harness-root").w(px(640.)).h(px(200.)).child(bar)
        }
    }

    let events = Rc::new(RefCell::new(Vec::new()));
    let nav_commands = Rc::new(RefCell::new(Vec::new()));
    let dark_theme = ResolvedTheme::resolve(
        ThemeOptions {
            mode: ThemeMode::Dark,
            density: Density::Comfortable,
            font_size: 16,
            ..ThemeOptions::default()
        },
        false,
    );

    let (view, vcx) = cx.add_window_view(|_, _| TopBarHarness {
        theme: dark_theme,
        active_tab: "tab-dyn".into(),
        compact: true,
        scroll_handle: ScrollHandle::new(),
        events: Rc::clone(&events),
        nav_commands: Rc::clone(&nav_commands),
        nav_state: ShellNavState {
            dock_visible: true,
            can_back: true,
            can_forward: false,
            hosted_in_caption_bar: false,
        },
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));

    let bar_bounds = vcx
        .debug_bounds("top-bar-root")
        .expect("top-bar-root must paint");
    assert_eq!(bar_bounds.size.height, px(TOP_BAR_HEIGHT));
    assert_eq!(bar_bounds.size.height, px(44.0));

    // Pinned tab must omit close button even if `on_close` was passed;
    // dynamic tab must render its close button.
    let (pin_inactive_bounds, dyn_tab_bounds, add_bounds) =
        vcx.update(|window, _| {
            assert!(
                window.find_all_by_label("Close Pinned").is_empty(),
                "pinned tab must omit close button"
            );
            let dyn_close = window.find_all_by_label("Close Dynamic");
            assert_eq!(
                dyn_close
                    .iter()
                    .filter(|n| n.visible()
                        && n.role() == Some(accesskit::Role::Button))
                    .count(),
                1,
                "dynamic tab must render one visible close button"
            );
            let tab_nodes = window.find_all_by_role(accesskit::Role::Tab);
            assert_eq!(
                tab_nodes.iter().filter(|n| n.visible()).count(),
                2,
                "both tabs must expose Role::Tab"
            );
            assert_eq!(
                window
                    .find_all_by_role(accesskit::Role::TabList)
                    .iter()
                    .filter(|n| n.visible())
                    .count(),
                1
            );
            let pin_node = window
                .find_all_by_label("Pinned")
                .into_iter()
                .find(|n| n.visible() && n.role() == Some(accesskit::Role::Tab))
                .expect("pinned tab");
            assert_eq!(pin_node.selected(), Some(false));
            let dyn_node = window
                .find_all_by_label("Dynamic")
                .into_iter()
                .find(|n| n.visible() && n.role() == Some(accesskit::Role::Tab))
                .expect("dynamic tab");
            assert_eq!(dyn_node.selected(), Some(true));
            let add_node = window
                .find_all_by_label("Add tab")
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .expect("add tab button");
            (pin_node.bounds(), dyn_node.bounds(), add_node.bounds())
        });
    // Non-overflowing `+` button sits directly after the last tab.
    assert!(
        add_bounds.origin.x >= dyn_tab_bounds.right()
            && add_bounds.origin.x <= dyn_tab_bounds.right() + px(16.),
        "non-overflowing + button should hug last tab: dyn={dyn_tab_bounds:?}, add={add_bounds:?}"
    );

    // Clicking dynamic close button must fire ONLY `close:dyn`, NOT `select:dyn`.
    let close_center = vcx.update(|window, _| {
        window
            .find_all_by_label("Close Dynamic")
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("dynamic close button")
            .bounds()
            .center()
    });
    vcx.simulate_click(close_center, Modifiers::none());
    assert_eq!(events.borrow().as_slice(), ["close:dyn"]);

    // Clicking dynamic tab body (away from `×`) fires ONLY `select:dyn`.
    events.borrow_mut().clear();
    let dyn_body = gpui::point(
        dyn_tab_bounds.origin.x + px(12.),
        dyn_tab_bounds.center().y,
    );
    vcx.simulate_click(dyn_body, Modifiers::none());
    assert_eq!(events.borrow().as_slice(), ["select:dyn"]);

    // Clicking pinned tab (compact inactive with icon+badge) fires `select:pin`.
    events.borrow_mut().clear();
    vcx.simulate_click(pin_inactive_bounds.center(), Modifiers::none());
    assert_eq!(events.borrow().as_slice(), ["select:pin"]);

    // Activating the compact pinned tab expands it to show its full label.
    view.update(vcx, |this, cx| {
        this.active_tab = "tab-pin".into();
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let pin_active_bounds = vcx.update(|window, _| {
        let pin_node = window
            .find_all_by_label("Pinned")
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(accesskit::Role::Tab))
            .expect("active pinned tab");
        assert_eq!(pin_node.selected(), Some(true));
        pin_node.bounds()
    });
    assert!(
        pin_active_bounds.size.width > pin_inactive_bounds.size.width,
        "active compact pinned tab must expand to show label: active={pin_active_bounds:?}, inactive={pin_inactive_bounds:?}"
    );

    // Clicking `+` add trigger fires `add`.
    events.borrow_mut().clear();
    let add_center = vcx.update(|window, _| {
        window
            .find_all_by_label("Add tab")
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(accesskit::Role::Button))
            .expect("add tab button")
            .bounds()
            .center()
    });
    vcx.simulate_click(add_center, Modifiers::none());
    assert_eq!(events.borrow().as_slice(), ["add"]);

    // Clicking nav controls: enabled buttons emit commands; disabled Forward does not.
    for label in ["Toggle dock", "Search", "Back", "Forward"] {
        let center = vcx.update(|window, _| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .unwrap_or_else(|| panic!("missing nav button {label}"))
                .bounds()
                .center()
        });
        vcx.simulate_click(center, Modifiers::none());
    }
    assert_eq!(
        nav_commands.borrow().as_slice(),
        [
            ShellNavCommand::ToggleDock,
            ShellNavCommand::OpenSearch,
            ShellNavCommand::Back,
        ]
    );

    // Enable forward and click again -> emits Forward.
    nav_commands.borrow_mut().clear();
    view.update(vcx, |this, cx| {
        this.nav_state.can_forward = true;
        cx.notify();
    });
    vcx.update(|window, cx| window.draw(cx).clear(cx));
    let forward_center = vcx.update(|window, _| {
        window
            .find_all_by_label("Forward")
            .into_iter()
            .find(|n| n.visible() && n.role() == Some(accesskit::Role::Button))
            .expect("forward button")
            .bounds()
            .center()
    });
    vcx.simulate_click(forward_center, Modifiers::none());
    assert_eq!(nav_commands.borrow().as_slice(), [ShellNavCommand::Forward]);
}

#[gpui::test]
fn tab_strip_scrolls_horizontally_on_overflow_while_keeping_44px_single_row(
    cx: &mut TestAppContext,
) {
    struct OverflowHarness {
        theme: ResolvedTheme,
        scroll_handle: ScrollHandle,
        ui: UiContext,
    }

    impl Render for OverflowHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let strip = TopBarTabStrip::new("overflow-tabs", "Tabs")
                .track_scroll(&self.scroll_handle)
                .tabs((0..10_usize).map(|i| {
                    TopBarTab::new(
                        ("overflow-tab", i),
                        format!("Workspace Tab {i}"),
                    )
                    .active(i == 0)
                }))
                .on_add("overflow-add", "New tab", |_, _, _| {})
                .on_add_anchor("overflow-add-anchor", &self.ui);
            let bar = TopBar::new("overflow-top-bar")
                .surface(TopBarSurface::Card)
                .center(strip.theme(self.theme))
                .theme(self.theme)
                .debug_selector("overflow-bar");
            let dock_bar = TopBar::new("dock-top-bar")
                .surface(TopBarSurface::Dock)
                .bottom_divider(false)
                .leading(div().child("Workspace"))
                .trailing(top_bar_badge("2", &self.theme))
                .theme(self.theme)
                .debug_selector("dock-bar");
            div()
                .id("overflow-root")
                .w(px(320.))
                .h(px(120.))
                .flex()
                .flex_col()
                .child(bar)
                .child(dock_bar)
        }
    }

    let (view, vcx) = cx.add_window_view(|_, cx| OverflowHarness {
        theme: ResolvedTheme::default(),
        scroll_handle: ScrollHandle::new(),
        ui: UiContext::new(ThemeOptions::default(), false, cx),
    });
    draw_once(vcx);

    let bar_bounds = vcx
        .debug_bounds("overflow-bar")
        .expect("overflow-bar must paint");
    assert_eq!(bar_bounds.size.height, px(TOP_BAR_HEIGHT));
    assert_eq!(bar_bounds.size.width, px(320.));
    let dock_bounds =
        vcx.debug_bounds("dock-bar").expect("dock-bar must paint");
    assert_eq!(dock_bounds.size.height, px(TOP_BAR_HEIGHT));
    assert_eq!(dock_bounds.size.width, px(320.));

    let vp_bounds = view.read_with(vcx, |this, _| this.scroll_handle.bounds());
    let max_offset =
        view.read_with(vcx, |this, _| this.scroll_handle.max_offset());
    assert!(
        vp_bounds.size.width > px(200.) && vp_bounds.size.height >= px(28.),
        "horizontal scroll viewport must retain non-collapsed bounds; got {vp_bounds:?}"
    );
    assert!(
        max_offset.x > px(100.),
        "10 tabs inside 320px TopBar must scroll horizontally; got {max_offset:?}"
    );
    assert_eq!(
        max_offset.y,
        px(0.),
        "single-row tab strip must never overflow vertically; got {max_offset:?}"
    );

    let add_bounds = vcx.update(|window, _| {
        window
            .find_all_by_label("New tab")
            .into_iter()
            .find(gpui_kit::test::ElementSnapshot::visible)
            .expect("add button stays visible on overflow")
            .bounds()
    });
    assert!(
        add_bounds.right() <= px(320.)
            && add_bounds.size == size(px(28.), px(28.)),
        "trailing + button must stay inside 320px bar; got {add_bounds:?}"
    );
    let anchor_bounds = view
        .read_with(vcx, |this, cx| {
            this.ui
                .overlays
                .read(cx)
                .anchor_bounds("overflow-add-anchor")
        })
        .expect("on_add_anchor must register bounds on overflow");
    assert_eq!(anchor_bounds, add_bounds);
}

#[gpui::test]
fn split_dock_nav_clears_macos_inset_at_min_dock_width_and_aligns_symmetrically(
    cx: &mut TestAppContext,
) {
    struct DockNavHarness {
        theme: ResolvedTheme,
        width: f32,
        leading_inset: f32,
        draggable: bool,
    }

    impl Render for DockNavHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let labels = ShellNavLabels {
                toggle_dock: "Toggle dock".into(),
                search: "Search".into(),
                back: "Back".into(),
                forward: "Forward".into(),
            };
            let (leading, trailing) = shell_nav_split_groups(
                ShellNavState {
                    dock_visible: true,
                    can_back: true,
                    can_forward: true,
                    hosted_in_caption_bar: false,
                },
                labels,
                self.leading_inset > 0.0,
                &self.theme,
                |_, _, _| {},
            );
            let bar = TopBar::new("dock-nav-test")
                .surface(TopBarSurface::Dock)
                .leading_inset(px(self.leading_inset))
                .draggable(self.draggable)
                .leading(leading)
                .trailing(trailing)
                .theme(self.theme)
                .debug_selector("dock-nav-bar");
            div().w(px(self.width)).h(px(80.)).child(bar)
        }
    }

    let comfortable = ResolvedTheme::resolve(
        ThemeOptions {
            density: Density::Comfortable,
            font_size: 16,
            ..ThemeOptions::default()
        },
        false,
    );
    // Inner width of dock-top-bar inside a 200px DOCK_MIN_WIDTH column
    // after 6px resize handle + 1px divider is 193px.
    let (view, vcx) = cx.add_window_view(|_, _| DockNavHarness {
        theme: comfortable,
        width: 193.0,
        leading_inset: crate::MACOS_TRAFFIC_LIGHT_INSET,
        draggable: true,
    });
    draw_once(vcx);

    let bar = vcx.debug_bounds("dock-nav-bar").expect("dock bar paints");
    vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .unwrap_or_else(|| panic!("missing button {label}"))
                .bounds()
        };
        let toggle = find("Toggle dock");
        let search = find("Search");
        let back = find("Back");
        let forward = find("Forward");
        assert!(
            toggle.left() >= bar.left() + px(75.5),
            "toggle {toggle:?} must clear 76px traffic-light inset on {bar:?}"
        );
        assert!(
            search.right() < back.left(),
            "left pair {search:?} must not overlap right pair {back:?}"
        );
        assert!(
            forward.right() <= bar.right() + px(0.5),
            "forward {forward:?} must fit within min-width dock bar {bar:?}"
        );
    });

    // Standard 248px non-inset dock renders symmetrical flush-left and flush-right groups.
    view.update(vcx, |this, cx| {
        this.width = 248.0;
        this.leading_inset = 0.0;
        this.draggable = false;
        cx.notify();
    });
    draw_once(vcx);
    let wide_bar = vcx
        .debug_bounds("dock-nav-bar")
        .expect("wide dock bar paints");
    vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .unwrap_or_else(|| panic!("missing button {label}"))
                .bounds()
        };
        let toggle = find("Toggle dock");
        let search = find("Search");
        let back = find("Back");
        let forward = find("Forward");
        assert!(toggle.left() - wide_bar.left() <= px(16.0));
        assert!(wide_bar.right() - forward.right() <= px(16.0));
        assert!(back.left() - search.right() >= px(40.0));
    });
}

#[gpui::test]
fn shell_nav_caption_controls_lock_28px_extent_and_dispatch_commands(
    cx: &mut TestAppContext,
) {
    struct CaptionNavHarness {
        theme: ResolvedTheme,
        state: ShellNavState,
        commands: Rc<RefCell<Vec<ShellNavCommand>>>,
    }

    impl Render for CaptionNavHarness {
        fn render(
            &mut self,
            _window: &mut Window,
            _cx: &mut Context<'_, Self>,
        ) -> impl IntoElement {
            let commands = Rc::clone(&self.commands);
            let controls = shell_nav_caption_controls(
                self.state,
                ShellNavLabels {
                    toggle_dock: "Toggle dock".into(),
                    search: "Search".into(),
                    back: "Back".into(),
                    forward: "Forward".into(),
                },
                &self.theme,
                move |cmd, _, _| {
                    commands.borrow_mut().push(cmd);
                },
            );
            div()
                .w(px(320.))
                .h(px(crate::WINDOW_CAPTION_HEIGHT))
                .flex()
                .items_center()
                .child(controls)
        }
    }

    let commands = Rc::new(RefCell::new(Vec::new()));
    let comfortable = ResolvedTheme::resolve(
        ThemeOptions {
            density: Density::Comfortable,
            font_size: 16,
            ..ThemeOptions::default()
        },
        false,
    );
    let (_view, vcx) = cx.add_window_view(|_, _| CaptionNavHarness {
        theme: comfortable,
        state: ShellNavState {
            dock_visible: true,
            can_back: true,
            can_forward: false,
            hosted_in_caption_bar: true,
        },
        commands: Rc::clone(&commands),
    });
    draw_once(vcx);

    let (toggle, search, back, forward) = vcx.update(|window, _| {
        let find = |label: &str| {
            window
                .find_all_by_label(label)
                .into_iter()
                .find(|n| {
                    n.visible() && n.role() == Some(accesskit::Role::Button)
                })
                .unwrap_or_else(|| panic!("missing button {label}"))
                .bounds()
        };
        (
            find("Toggle dock"),
            find("Search"),
            find("Back"),
            find("Forward"),
        )
    });

    for (name, bounds) in [
        ("toggle", toggle),
        ("search", search),
        ("back", back),
        ("forward", forward),
    ] {
        assert_eq!(
            bounds.size.width,
            px(CAPTION_NAV_BUTTON_EXTENT),
            "{name} width must lock to 28px at Comfortable/16px"
        );
        assert_eq!(
            bounds.size.height,
            px(CAPTION_NAV_BUTTON_EXTENT),
            "{name} height must lock to 28px at Comfortable/16px"
        );
    }
    assert!(toggle.right() <= search.left());
    assert!(search.right() < back.left());
    assert!(back.right() <= forward.left());

    vcx.simulate_click(toggle.center(), Modifiers::none());
    vcx.simulate_click(search.center(), Modifiers::none());
    vcx.simulate_click(back.center(), Modifiers::none());
    vcx.simulate_click(forward.center(), Modifiers::none());
    assert_eq!(
        *commands.borrow(),
        vec![
            ShellNavCommand::ToggleDock,
            ShellNavCommand::OpenSearch,
            ShellNavCommand::Back,
        ]
    );
}

fn draw_once(cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
}
