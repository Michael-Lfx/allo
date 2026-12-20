//! Unified A2 top shell navigation bar (`RenderOnce`, zero host entity coupling).
//!
//! Layout:
//! - Left: floating Tasks drawer launcher (with live un-truncated running and
//!   waiting counts) + independent global search trigger (`Ctrl/Cmd+K`).
//! - Center: `Chat` / `Memory` / `Library` segmented navigation (wraps cleanly
//!   onto a second centered row when the shell content width is `< 800px`).
//! - Right: Router-only `Fold section` (or `Return to Router` when viewing a
//!   Work session), `Deliverables` right-drawer toggle, and the unique user
//!   avatar anchor (with a compact unread/environment attention dot).

use std::rc::Rc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    App, FontWeight, IntoElement, SharedString, Window, div, prelude::*, px,
};

use crate::app::Section;

/// Content-area logical width below which the three centered primary tabs wrap
/// onto a dedicated second row (`A2` README §2).
pub(in crate::app) const NARROW_NAV_BREAKPOINT_PX: f32 = 800.0;

/// Height of the wrapped second navigation row when [`is_narrow_nav`] is true.
const NARROW_NAV_ROW_HEIGHT_PX: f32 = 38.0;

/// Measured `OverlayHost` anchor identifier for the top-left Tasks launcher.
pub(in crate::app) const TASKS_DRAWER_ANCHOR_ID: &str = "a2-tasks-trigger";

/// Measured `OverlayHost` anchor identifier for the unique top-right avatar.
pub(in crate::app) const USER_AVATAR_ANCHOR_ID: &str = "user-avatar-trigger";

/// Returns whether the centered primary navigation tabs should wrap onto a
/// second row at the given measured logical shell width.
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
    /// `None` when viewing a secondary page (Updates, Board, Skills, Automation).
    #[must_use]
    pub(in crate::app) const fn from_section(section: Section) -> Option<Self> {
        match section {
            Section::Studio => Some(Self::Chat),
            Section::More => Some(Self::Memory),
            Section::Library | Section::Creation => Some(Self::Library),
            Section::AiHardware => Some(Self::AiHardware),
            Section::Updates
            | Section::Board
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
    FoldSection,
    ReturnToRouter,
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
    pub(in crate::app) tasks_running_a11y: SharedString,
    pub(in crate::app) tasks_waiting_a11y: SharedString,
    pub(in crate::app) search: SharedString,
    pub(in crate::app) chat: SharedString,
    pub(in crate::app) memory: SharedString,
    pub(in crate::app) library: SharedString,
    pub(in crate::app) ai_hardware: SharedString,
    pub(in crate::app) fold_section: SharedString,
    pub(in crate::app) return_to_router: SharedString,
    pub(in crate::app) deliverables: SharedString,
    pub(in crate::app) deliverables_a11y: SharedString,
    pub(in crate::app) user_menu: SharedString,
}

/// Read-only inputs required to render the unified A2 top shell bar.
pub(in crate::app) struct ShellTopBarProps<'a> {
    pub(in crate::app) active_tab: Option<PrimaryNavTab>,
    pub(in crate::app) tasks_drawer_open: bool,
    pub(in crate::app) running_count: usize,
    pub(in crate::app) waiting_count: usize,
    pub(in crate::app) show_fold_section: bool,
    pub(in crate::app) can_fold_section: bool,
    pub(in crate::app) show_return_to_router: bool,
    pub(in crate::app) show_deliverables_toggle: bool,
    pub(in crate::app) deliverables_open: bool,
    pub(in crate::app) deliverable_count: usize,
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

/// Renders the unified A2 top shell bar (single `44px` row on wide windows,
/// wrapping the centered segmented tabs onto a second row below `800px`).
pub(in crate::app) fn render_shell_top_bar(
    props: ShellTopBarProps<'_>,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let control_h = theme::top_bar_control_height(&theme);
    let pad_left = if props.macos_leading_inset {
        px(theme::MACOS_TRAFFIC_LIGHT_INSET)
    } else {
        px(12.)
    };
    let left_controls = render_left_controls(&props, control_h);
    let right_controls = render_right_controls(&props, control_h);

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

    let mut bar = v_flex()
        .id("a2-shell-top-bar")
        .debug_selector(|| "a2-shell-top-bar".to_owned())
        .w_full()
        .flex_shrink_0()
        .bg(theme.canvas())
        .text_color(theme.ink())
        .font(theme::ui_font())
        .child(primary_row);

    if props.narrow_nav {
        bar = bar.child(
            h_flex()
                .id("a2-shell-top-bar-narrow-nav")
                .debug_selector(|| "a2-shell-top-bar-narrow-nav".to_owned())
                .w_full()
                .h(px(NARROW_NAV_ROW_HEIGHT_PX))
                .px(px(12.))
                .pb(px(4.))
                .justify_center()
                .child(render_primary_nav(&props)),
        );
    }

    bar.child(theme::h_divider().theme(theme))
}

fn render_left_controls(
    props: &ShellTopBarProps<'_>,
    control_h: gpui::Pixels,
) -> impl IntoElement + use<> {
    let theme = props.theme;
    let caption = theme.text_metrics(theme::TextRole::Caption);
    let a11y_label = format_tasks_a11y_label(
        &props.labels.tasks,
        &props.labels.tasks_running_a11y,
        &props.labels.tasks_waiting_a11y,
        props.running_count,
        props.waiting_count,
    );
    let on_tasks = Rc::clone(&props.on_action);
    let open = props.tasks_drawer_open;
    let running_count = props.running_count;
    let waiting_count = props.waiting_count;
    let policy = theme.motion_policy();

    // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
    // `Action::Expand`, so keeping the plain button role stays clickable via UIA.
    let tasks_btn =
        theme::interactive(TASKS_DRAWER_ANCHOR_ID, a11y_label, &theme)
            .debug_selector(|| TASKS_DRAWER_ANCHOR_ID.to_owned())
            .h(control_h)
            .px(theme.space(10.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(if open {
                theme.control_border_hover()
            } else {
                theme.control_border()
            })
            .bg(if open { theme.soft() } else { theme.card() })
            .text_color(theme.ink())
            .h_flex()
            .gap(px(6.))
            .whitespace_nowrap()
            .font(theme::ui_font())
            .text_size(caption.size)
            .line_height(caption.line_height)
            .font_weight(FontWeight::MEDIUM)
            .hover(move |style| {
                style
                    .bg(theme.soft())
                    .border_color(theme.control_border_hover())
            })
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
            .child(props.labels.tasks.clone())
            .when(running_count > 0, |btn| {
                btn.child(
                    theme::StatusPill::new(running_count.to_string())
                        .active()
                        .compact()
                        .rounded(px(5.))
                        .leading(
                            theme::icons::loader_circle()
                                .size(px(11.))
                                .spinning(policy),
                        )
                        .debug_selector("a2-tasks-running-count"),
                )
            })
            .when(waiting_count > 0, |btn| {
                btn.child(
                    theme::StatusPill::new(waiting_count.to_string())
                        .warning()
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
    .framed()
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
            tasks_btn,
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

    let fold_or_return = if props.show_fold_section {
        let on_fold = Rc::clone(&props.on_action);
        Some(
            theme::Button::new(
                "a2-fold-section",
                props.labels.fold_section.clone(),
            )
            .ghost()
            .size(theme::ControlSize::Small)
            .height(control_h)
            .disabled(!props.can_fold_section)
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_fold(ShellTopBarAction::FoldSection, window, cx);
            })
            .into_any_element(),
        )
    } else if props.show_return_to_router {
        let on_return = Rc::clone(&props.on_action);
        Some(
            theme::Button::new(
                "a2-return-to-router",
                props.labels.return_to_router.clone(),
            )
            .secondary()
            .size(theme::ControlSize::Small)
            .height(control_h)
            .icon(theme::icons::chevron_left().size(px(13.)))
            .on_click(move |_event, window, cx| {
                cx.stop_propagation();
                on_return(ShellTopBarAction::ReturnToRouter, window, cx);
            })
            .into_any_element(),
        )
    } else {
        None
    };

    let deliverables = props.show_deliverables_toggle.then(|| {
        let on_toggle = Rc::clone(&props.on_action);
        let open = props.deliverables_open;
        let count = props.deliverable_count;
        theme::interactive(
            "deliverables",
            props.labels.deliverables_a11y.clone(),
            &theme,
        )
        .debug_selector(|| "deliverables".to_owned())
        .h(control_h)
        .px(theme.space(8.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(if open {
            theme.control_border_hover()
        } else {
            theme.canvas().opacity(0.)
        })
        .bg(if open {
            theme.soft()
        } else {
            theme.canvas().opacity(0.)
        })
        .text_color(if open { theme.ink() } else { theme.muted() })
        .h_flex()
        .gap(px(5.))
        .whitespace_nowrap()
        .font(theme::ui_font())
        .text_size(caption.size)
        .line_height(caption.line_height)
        .hover(move |style| style.bg(theme.soft()).text_color(theme.ink()))
        .child(theme::icons::panel_right().size(px(15.)).flex_none())
        .when(!props.narrow_nav, |btn| {
            btn.child(props.labels.deliverables.clone())
        })
        .when(count > 0, |btn| {
            btn.child(theme::top_bar_badge(count.to_string(), &theme))
        })
        .on_click(move |_event, window, cx| {
            cx.stop_propagation();
            on_toggle(ShellTopBarAction::ToggleDeliverables, window, cx);
        })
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
        .children(fold_or_return)
        .children(deliverables)
        .child(theme::anchor_trigger(
            avatar_btn,
            USER_AVATAR_ANCHOR_ID,
            props.ui,
        ))
}

fn format_tasks_a11y_label(
    base: &str,
    running_label: &str,
    waiting_label: &str,
    running_count: usize,
    waiting_count: usize,
) -> String {
    match (running_count, waiting_count) {
        (0, 0) => base.to_owned(),
        (r, 0) => format!("{base} · {r} {running_label}"),
        (0, w) => format!("{base} · {w} {waiting_label}"),
        (r, w) => format!("{base} · {r} {running_label} · {w} {waiting_label}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{PrimaryNavTab, format_tasks_a11y_label, is_narrow_nav};
    use crate::app::Section;

    #[test]
    fn narrow_nav_wraps_strictly_below_800px_once_measured() {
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
            Section::Updates,
            Section::Board,
            Section::Automation,
            Section::Skills,
            Section::MySkills,
        ] {
            assert_eq!(PrimaryNavTab::from_section(secondary), None);
        }
    }

    #[test]
    fn tasks_a11y_label_keeps_exact_untruncated_counts() {
        assert_eq!(
            format_tasks_a11y_label("Tasks", "running", "waiting", 0, 0),
            "Tasks"
        );
        assert_eq!(
            format_tasks_a11y_label("Tasks", "running", "waiting", 1234, 0),
            "Tasks · 1234 running"
        );
        assert_eq!(
            format_tasks_a11y_label("Tasks", "running", "waiting", 0, 12),
            "Tasks · 12 waiting"
        );
        assert_eq!(
            format_tasks_a11y_label("Tasks", "running", "waiting", 8, 3),
            "Tasks · 8 running · 3 waiting"
        );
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
