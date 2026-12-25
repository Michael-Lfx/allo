//! Single-row shell with a page picker on narrow windows.

use std::rc::Rc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    App, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};

use crate::app::Section;

pub(in crate::app) const NARROW_NAV_BREAKPOINT_PX: f32 = 800.0;

pub(in crate::app) const PAGE_ANCHOR: &str = "shell-pages";

/// Measured `OverlayHost` anchor identifier for the top-left Tasks launcher.
pub(in crate::app) const TASKS_DRAWER_ANCHOR_ID: &str = "a2-tasks-trigger";

/// Measured `OverlayHost` anchor identifier for the unique top-right avatar.
pub(in crate::app) const USER_AVATAR_ANCHOR_ID: &str = "user-avatar-trigger";

#[must_use]
pub(in crate::app) fn is_narrow_nav(shell_width_px: f32) -> bool {
    shell_width_px > 0.0 && shell_width_px < NARROW_NAV_BREAKPOINT_PX
}

/// Top-level primary tabs displayed in the center segmented control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum PrimaryNavTab {
    Chat,
    Memory,
    Library,
    AiHardware,
}

impl PrimaryNavTab {
    /// Maps an application [`Section`] to its highlighted primary tab, or
    /// `None` when viewing a secondary page (Board, Skills, Automation).
    #[must_use]
    pub(in crate::app) const fn from_section(section: Section) -> Option<Self> {
        match section {
            Section::Studio => Some(Self::Chat),
            Section::More => Some(Self::Memory),
            Section::Library | Section::Creation => Some(Self::Library),
            Section::AiHardware => Some(Self::AiHardware),
            Section::Board
            | Section::Automation
            | Section::Skills
            | Section::MySkills => None,
        }
    }
}

/// User interactions emitted by [`render_shell_top_bar`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum ShellTopBarAction {
    ToggleTasksDrawer,
    OpenSearch,
    SelectTab(PrimaryNavTab),
    TogglePages,
    ToggleDeliverables,
    ToggleUserMenu,
}

/// Callback invoked when the user activates any control in [`render_shell_top_bar`].
pub(in crate::app) type ShellTopBarActionHandler =
    Rc<dyn Fn(ShellTopBarAction, &mut Window, &mut App) + 'static>;

/// Pre-localized labels supplied by the host shell so this view stays pure.
#[derive(Clone, Debug)]
pub(in crate::app) struct ShellTopBarLabels {
    pub(in crate::app) tasks: SharedString,
    pub(in crate::app) tasks_waiting_a11y: SharedString,
    pub(in crate::app) search: SharedString,
    pub(in crate::app) chat: SharedString,
    pub(in crate::app) memory: SharedString,
    pub(in crate::app) library: SharedString,
    pub(in crate::app) ai_hardware: SharedString,
    pub(in crate::app) pages: SharedString,
    pub(in crate::app) deliverables: SharedString,
    pub(in crate::app) user_menu: SharedString,
}

/// Read-only inputs required to render the unified A2 top shell bar.
pub(in crate::app) struct ShellTopBarProps<'a> {
    pub(in crate::app) automation: Option<gpui::AnyElement>,
    pub(in crate::app) active_tab: Option<PrimaryNavTab>,
    pub(in crate::app) tasks_drawer_open: bool,
    pub(in crate::app) waiting_count: usize,
    pub(in crate::app) pages_open: bool,
    pub(in crate::app) show_deliverables_toggle: bool,
    pub(in crate::app) deliverables_open: bool,
    pub(in crate::app) user_initial: SharedString,
    pub(in crate::app) user_menu_open: bool,
    pub(in crate::app) unread_notifications: usize,
    pub(in crate::app) env_needs_attention: bool,
    pub(in crate::app) narrow_nav: bool,
    pub(in crate::app) draggable: bool,
    pub(in crate::app) macos_leading_inset: bool,
    pub(in crate::app) rtl: bool,
    pub(in crate::app) labels: ShellTopBarLabels,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) on_action: ShellTopBarActionHandler,
}

/// Renders the shared circular initial avatar used by the top bar and account menu.
pub(in crate::app) fn avatar_mark(
    theme: ResolvedTheme,
    initial: &str,
) -> impl IntoElement + use<> {
    div()
        .size(px(28.))
        .flex_none()
        .rounded(theme.radius_pill())
        .bg(theme.ink())
        .text_color(theme.on_ink())
        .flex()
        .items_center()
        .justify_center()
        .text_size(theme.caption_size())
        .font_weight(FontWeight::MEDIUM)
        .child(initial.to_owned())
}

pub(in crate::app) fn render_shell_top_bar(
    mut props: ShellTopBarProps<'_>,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let control_h = theme::top_bar_control_height(&theme);
    let pad_left = if props.macos_leading_inset {
        px(theme::MACOS_TRAFFIC_LIGHT_INSET)
    } else {
        px(12.)
    };
    let left_controls = render_left_controls(&props, control_h);
    let right_controls = h_flex()
        .children(props.automation.take())
        .child(render_right_controls(&props, control_h));

    let mut primary_row = h_flex()
        .id("a2-shell-top-bar-row")
        .w_full()
        .h(px(theme::TOP_BAR_HEIGHT))
        .pl(pad_left)
        .pr(px(12.))
        .gap(theme.space(8.));

    if props.draggable {
        primary_row =
            primary_row.window_control_area(gpui::WindowControlArea::Drag);
        #[cfg(target_os = "macos")]
        {
            primary_row = primary_row.on_mouse_down(
                gpui::MouseButton::Left,
                |event, window, _cx| {
                    if event.click_count == 2 {
                        window.titlebar_double_click();
                    }
                },
            );
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            primary_row = primary_row.on_mouse_down(
                gpui::MouseButton::Left,
                |event, window, _cx| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    }
                },
            );
        }
    }

    if props.narrow_nav {
        primary_row = primary_row
            .justify_between()
            .child(
                h_flex()
                    .flex_none()
                    .when(props.draggable, gpui::InteractiveElement::occlude)
                    .child(left_controls),
            )
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .justify_center()
                    .when(props.draggable, gpui::InteractiveElement::occlude)
                    .child(render_page_picker(&props, control_h)),
            )
            .child(
                h_flex()
                    .flex_none()
                    .when(props.draggable, gpui::InteractiveElement::occlude)
                    .child(right_controls),
            );
    } else {
        // Symmetric `flex_1` sides keep the segmented control optically centered
        // while preventing overlap when left/right content widths differ.
        primary_row = primary_row
            .child(
                h_flex().flex_1().min_w_0().justify_start().child(
                    h_flex()
                        .flex_none()
                        .when(
                            props.draggable,
                            gpui::InteractiveElement::occlude,
                        )
                        .child(left_controls),
                ),
            )
            .child(
                h_flex()
                    .flex_none()
                    .justify_center()
                    .when(props.draggable, gpui::InteractiveElement::occlude)
                    .child(render_primary_nav(&props)),
            )
            .child(
                h_flex().flex_1().min_w_0().justify_end().child(
                    h_flex()
                        .flex_none()
                        .when(
                            props.draggable,
                            gpui::InteractiveElement::occlude,
                        )
                        .child(right_controls),
                ),
            );
    }

    let bar = v_flex()
        .id("a2-shell-top-bar")
        .debug_selector(|| "a2-shell-top-bar".to_owned())
        .w_full()
        .flex_shrink_0()
        .bg(theme.canvas())
        .text_color(theme.ink())
        .font(theme::ui_font())
        .child(primary_row);

    bar.child(theme::h_divider().theme(theme))
}

fn render_left_controls(
    props: &ShellTopBarProps<'_>,
    control_h: gpui::Pixels,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let caption = theme.text_metrics(theme::TextRole::Caption);
    let a11y_label = if props.waiting_count == 0 {
        props.labels.tasks.to_string()
    } else {
        format!(
            "{} · {} {}",
            props.labels.tasks,
            props.waiting_count,
            props.labels.tasks_waiting_a11y
        )
    };
    let on_tasks = Rc::clone(&props.on_action);
    let open = props.tasks_drawer_open;
    let waiting_count = props.waiting_count;

    // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
    // `Action::Expand`, so keeping the plain button role stays clickable via UIA.
    let tasks_btn =
        theme::interactive(TASKS_DRAWER_ANCHOR_ID, a11y_label, &theme)
            .debug_selector(|| TASKS_DRAWER_ANCHOR_ID.to_owned())
            .h(control_h)
            .px(theme.space(10.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(theme.control_border().opacity(0.))
            .text_color(if open { theme.ink() } else { theme.muted() })
            .h_flex()
            .gap(px(6.))
            .whitespace_nowrap()
            .font(theme::ui_font())
            .text_size(caption.size)
            .line_height(caption.line_height)
            .font_weight(FontWeight::NORMAL)
            .child(
                theme::icons::list_check()
                    .size(px(14.))
                    .flex_none()
                    .text_color(if open {
                        theme.ink()
                    } else {
                        theme.toolbar_icon()
                    }),
            )
            .when(!props.narrow_nav, |btn| {
                btn.child(props.labels.tasks.clone())
            })
            .when(waiting_count > 0, |btn| {
                btn.child(
                    theme::StatusPill::new(waiting_count.to_string())
                        .colors(theme.canvas().opacity(0.), theme.muted())
                        .compact()
                        .rounded(px(5.))
                        .debug_selector("a2-tasks-waiting-count"),
                )
            })
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_tasks(ShellTopBarAction::ToggleTasksDrawer, window, cx);
            });

    let on_search = Rc::clone(&props.on_action);
    let search_tip = format!(
        "{} ({})",
        props.labels.search,
        if cfg!(target_os = "macos") {
            "⌘K"
        } else {
            "Ctrl+K"
        }
    );
    let search_btn = theme::IconButton::new(
        "a2-search-trigger",
        props.labels.search.clone(),
        theme::icons::search()
            .size(px(15.))
            .text_color(theme.toolbar_icon()),
    )
    .extent(control_h)
    .theme(theme)
    .debug_selector("a2-search-trigger")
    .tooltip("a2-search-tip", search_tip, props.ui, props.rtl)
    .on_click(move |_event, window, cx| {
        cx.stop_propagation();
        on_search(ShellTopBarAction::OpenSearch, window, cx);
    });

    h_flex()
        .flex_none()
        .gap(px(6.))
        .child(theme::anchor_trigger(
            theme::motion::navigation_hover(
                "tasks-ink",
                tasks_btn,
                theme,
                open,
                theme.motion_policy(),
            )
            .into_any_element(),
            TASKS_DRAWER_ANCHOR_ID,
            props.ui,
        ))
        .child(search_btn)
}

fn render_primary_nav(
    props: &ShellTopBarProps<'_>,
) -> impl IntoElement + use<> {
    let on_chat = Rc::clone(&props.on_action);
    let on_memory = Rc::clone(&props.on_action);
    let on_library = Rc::clone(&props.on_action);
    let on_ai_hardware = Rc::clone(&props.on_action);
    theme::SegmentedControl::new("a2-primary-nav", &props.theme)
        .underlined()
        .option(
            theme::SegmentedOption::new(
                "a2-nav-chat",
                props.labels.chat.clone(),
            )
            .selected(props.active_tab == Some(PrimaryNavTab::Chat))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_chat(
                    ShellTopBarAction::SelectTab(PrimaryNavTab::Chat),
                    window,
                    cx,
                );
            }),
        )
        .option(
            theme::SegmentedOption::new(
                "a2-nav-memory",
                props.labels.memory.clone(),
            )
            .selected(props.active_tab == Some(PrimaryNavTab::Memory))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_memory(
                    ShellTopBarAction::SelectTab(PrimaryNavTab::Memory),
                    window,
                    cx,
                );
            }),
        )
        .option(
            theme::SegmentedOption::new(
                "a2-nav-library",
                props.labels.library.clone(),
            )
            .selected(props.active_tab == Some(PrimaryNavTab::Library))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_library(
                    ShellTopBarAction::SelectTab(PrimaryNavTab::Library),
                    window,
                    cx,
                );
            }),
        )
        .option(
            theme::SegmentedOption::new(
                "a2-nav-ai-hardware",
                props.labels.ai_hardware.clone(),
            )
            .selected(props.active_tab == Some(PrimaryNavTab::AiHardware))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_ai_hardware(
                    ShellTopBarAction::SelectTab(PrimaryNavTab::AiHardware),
                    window,
                    cx,
                );
            }),
        )
}

fn render_right_controls(
    props: &ShellTopBarProps<'_>,
    control_h: gpui::Pixels,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let caption = theme.text_metrics(theme::TextRole::Caption);

    let deliverables = props.show_deliverables_toggle.then(|| {
        let on_toggle = Rc::clone(&props.on_action);
        let open = props.deliverables_open;
        let toggle = theme::interactive(
            "deliverables",
            props.labels.deliverables.clone(),
            &theme,
        )
        .debug_selector(|| "deliverables".to_owned())
        .h(control_h)
        .px(theme.space(8.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.control_border().opacity(0.))
        .text_color(if open { theme.ink() } else { theme.muted() })
        .h_flex()
        .gap(px(5.))
        .whitespace_nowrap()
        .font(theme::ui_font())
        .text_size(caption.size)
        .line_height(caption.line_height)
        .child(theme::icons::panel_right().size(px(15.)).flex_none())
        .when(!props.narrow_nav, |btn| {
            btn.child(props.labels.deliverables.clone())
        })
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            on_toggle(ShellTopBarAction::ToggleDeliverables, window, cx);
        });
        theme::motion::navigation_hover(
            "deliverables-ink",
            toggle,
            theme,
            open,
            theme.motion_policy(),
        )
    });

    let on_user = Rc::clone(&props.on_action);
    let has_unread = props.unread_notifications > 0;
    let has_env_alert = !has_unread && props.env_needs_attention;
    let avatar_btn = theme::interactive(
        USER_AVATAR_ANCHOR_ID,
        props.labels.user_menu.clone(),
        &theme,
    )
    .debug_selector(|| USER_AVATAR_ANCHOR_ID.to_owned())
    .relative()
    .size(control_h)
    .rounded(theme.radius_pill())
    .flex()
    .items_center()
    .justify_center()
    .when(props.user_menu_open, |btn| btn.bg(theme.dock_selected()))
    .hover(move |style| style.bg(theme.dock_hover()))
    .on_click(move |_event, window, cx| {
        cx.stop_propagation();
        on_user(ShellTopBarAction::ToggleUserMenu, window, cx);
    })
    .child(avatar_mark(theme, &props.user_initial))
    .when(has_unread || has_env_alert, |btn| {
        let dot_color = if has_unread {
            theme.notification_badge_bg()
        } else {
            theme.status_attention()
        };
        let dot_selector = if has_unread {
            "a2-avatar-unread-dot"
        } else {
            "a2-avatar-env-dot"
        };
        btn.child(
            div()
                .debug_selector(move || dot_selector.to_owned())
                .absolute()
                .top(px(1.))
                .right(px(1.))
                .size(px(8.))
                .rounded(theme.radius_pill())
                .border_1()
                .border_color(theme.canvas())
                .bg(dot_color),
        )
    });

    h_flex()
        .flex_none()
        .gap(px(6.))
        .children(deliverables.map(|btn| {
            theme::anchor_trigger(
                btn.into_any_element(),
                "deliverables",
                props.ui,
            )
        }))
        .child(theme::anchor_trigger(
            avatar_btn,
            USER_AVATAR_ANCHOR_ID,
            props.ui,
        ))
}

fn render_page_picker(
    props: &ShellTopBarProps<'_>,
    height: gpui::Pixels,
) -> impl IntoElement + use<> {
    let on_action = Rc::clone(&props.on_action);
    let label = match props.active_tab {
        Some(PrimaryNavTab::Chat) => &props.labels.chat,
        Some(PrimaryNavTab::Memory) => &props.labels.memory,
        Some(PrimaryNavTab::Library) => &props.labels.library,
        Some(PrimaryNavTab::AiHardware) => &props.labels.ai_hardware,
        None => &props.labels.pages,
    };
    theme::SelectField::new(
        PAGE_ANCHOR,
        props.labels.pages.clone(),
        label.clone(),
    )
    .height(height)
    .size(theme::ControlSize::Small)
    .expanded(props.pages_open)
    .anchor(PAGE_ANCHOR, props.ui)
    .on_click(move |_, window, cx| {
        cx.stop_propagation();
        on_action(ShellTopBarAction::TogglePages, window, cx);
    })
}

#[cfg(test)]
mod tests {
    use super::{PrimaryNavTab, is_narrow_nav};
    use crate::app::Section;

    #[test]
    fn narrow_nav_uses_page_picker_strictly_below_800px_once_measured() {
        assert!(!is_narrow_nav(0.0));
        assert!(is_narrow_nav(390.0));
        assert!(is_narrow_nav(799.0));
        assert!(!is_narrow_nav(800.0));
        assert!(!is_narrow_nav(1280.0));
    }

    #[test]
    fn primary_nav_maps_all_primary_destinations() {
        assert_eq!(
            PrimaryNavTab::from_section(Section::Studio),
            Some(PrimaryNavTab::Chat)
        );
        assert_eq!(
            PrimaryNavTab::from_section(Section::More),
            Some(PrimaryNavTab::Memory)
        );
        assert_eq!(
            PrimaryNavTab::from_section(Section::Library),
            Some(PrimaryNavTab::Library)
        );
        assert_eq!(
            PrimaryNavTab::from_section(Section::Creation),
            Some(PrimaryNavTab::Library)
        );
        assert_eq!(
            PrimaryNavTab::from_section(Section::AiHardware),
            Some(PrimaryNavTab::AiHardware)
        );
        for secondary in [
            Section::Board,
            Section::Automation,
            Section::Skills,
            Section::MySkills,
        ] {
            assert_eq!(PrimaryNavTab::from_section(secondary), None);
        }
    }

    #[gpui::test]
    fn primary_nav_roundtrip(cx: &gpui::TestAppContext) {
        use crate::app::test_support::{
            open_sized_app, settle_frames, test_root,
        };
        let root = test_root("nav-roundtrip");
        let (app, mut vcx) = open_sized_app(cx, &root, 1280., 820.);
        app.update(&mut vcx, |app, cx| {
            app.screen = crate::app::Screen::Main;
            app.ota.update(cx, |ota, _| ota.set_checked(true));
            cx.notify();
        });
        settle_frames(&mut vcx);
        let agent =
            app.read_with(&vcx, |app, cx| app.studio.read(cx).agent.clone());
        let router = agent
            .ensure_primary_router_session()
            .expect("primary router");
        app.update(&mut vcx, |app, cx| {
            app.studio
                .update(cx, |panel, cx| panel.open_session(&router, cx));
        });
        let generation = agent.context_generation();
        for (id, section) in [
            ("memory", Section::More),
            ("chat", Section::Studio),
            ("library", Section::Library),
            ("ai-hardware", Section::AiHardware),
            ("chat", Section::Studio),
        ] {
            app.update(&mut vcx, |app, cx| {
                app.select_navigation(id, section, cx);
            });
            vcx.update(|window, cx| window.draw(cx).clear(cx));
            assert_eq!(app.read_with(&vcx, |app, _| app.section), section);
            assert_eq!(
                agent.context_generation(),
                generation,
                "top bar reselected the live session on {id}"
            );
        }
        drop(agent);
        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn a2_shell_top_bar_paints_primary_controls_and_opens_task_drawer(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::px;

        let root =
            crate::app::test_support::test_root("a2-shell-top-bar-render");
        let (app, vcx) = cx.add_window_view(|window, cx| {
            crate::app::FlowyApp::new(
                crate::session::SessionStore::new(root.clone()),
                false,
                window,
                cx,
            )
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.screen = crate::app::Screen::Main;
                app.ota.update(cx, |ota, _| ota.set_checked(true));
                cx.notify();
            });
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();

        assert!(
            vcx.debug_bounds("dock-nav-item").is_none(),
            "A2 shell must not paint legacy dock-nav-item"
        );
        for selector in [
            "a2-shell-top-bar",
            "a2-tasks-trigger",
            "a2-search-trigger",
            "user-avatar-trigger",
        ] {
            let bounds = vcx
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("{selector} must be painted"));
            assert!(bounds.size.width > px(0.), "{selector} width must be > 0");
            assert!(
                bounds.size.height > px(0.),
                "{selector} height must be > 0"
            );
        }
        let tasks_trigger = vcx
            .debug_bounds("a2-tasks-trigger")
            .expect("a2-tasks-trigger bounds");
        vcx.simulate_click(tasks_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.simulate_next_frame(cx);
            window.draw(cx).clear(cx);
        });
        vcx.run_until_parked();
        let drawer = vcx
            .debug_bounds("task-drawer-popover")
            .expect("clicking a2-tasks-trigger must paint task-drawer-popover");
        assert!(drawer.size.width > px(0.) && drawer.size.height > px(0.));

        drop(app);
        let _ = std::fs::remove_dir_all(root);
    }
}
