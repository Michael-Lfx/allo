//! Stateless left navigation dock shell assembled from chief card, primary nav,
//! task rows, and footer controls.
//!
//! Owns the [`DockProps`] / [`DockAction`] presentation boundary and renders
//! pure GPUI elements without host entity coupling.

mod chief_card;
mod footer;
mod task_rows;

use std::collections::HashMap;
use std::rc::Rc;

use flowy_agent::{AttentionItem, SessionSummary};
use flowy_studio::{AttentionNavTarget, StudioSurface};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, Entity, Pixels, Point,
    SharedString, Window, div, prelude::*, px,
};

use crate::app::Section;
use crate::app::notifications::NotificationCenter;
use crate::i18n::I18n;

pub(in crate::app) use footer::dock_avatar;

/// Single-frame read snapshot sampled once per dock render so sidebar
/// sections never re-scan `AgentHandle::list_sessions()` multiple times per
/// frame.
#[derive(Clone, Debug)]
pub(in crate::app) struct DockSessionSnapshot {
    pub(in crate::app) sessions: Vec<SessionSummary>,
    pub(in crate::app) active_session: Option<String>,
    pub(in crate::app) busy_ids: Vec<String>,
    pub(in crate::app) session_attentions: HashMap<String, Vec<AttentionItem>>,
}

impl DockSessionSnapshot {
    /// Projects one consistent Dock sidebar snapshot purely from Studio's
    /// cached [`flowy_studio::StudioReadSnapshot`] with zero render-time locks.
    #[must_use]
    pub(in crate::app) fn from_studio_read_snapshot(
        snapshot: &flowy_studio::StudioReadSnapshot,
    ) -> Self {
        Self {
            sessions: snapshot.session_summaries(),
            active_session: snapshot.active_session_id.clone(),
            busy_ids: snapshot.busy_root_and_session_ids(),
            session_attentions: snapshot.session_attentions.clone(),
        }
    }
}

/// User interaction emitted by [`render_dock`].
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) enum DockAction {
    OpenChiefAssistant,
    SelectNavigation {
        id: &'static str,
        section: Section,
    },
    ToggleTasksSection,
    OpenSession(String),
    OpenSessionMenuAt {
        session_id: String,
        position: Point<Pixels>,
    },
    ToggleSessionMenu(String),
    OpenAttentionTarget(AttentionNavTarget),
    ToggleUserMenu,
    ToggleNotificationPopover,
    BeginResize(Point<Pixels>),
    ResetWidth,
}

/// Callback invoked when the user interacts with any dock control.
pub(in crate::app) type DockActionHandler =
    Rc<dyn Fn(DockAction, &mut Window, &mut App) + 'static>;

/// Read-only inputs required to render the left navigation dock.
pub(in crate::app) struct DockProps<'a> {
    pub(in crate::app) dock_width: f32,
    pub(in crate::app) top_bar: Option<AnyElement>,
    pub(in crate::app) user_name: String,
    pub(in crate::app) section: Section,
    pub(in crate::app) studio_surface: StudioSurface,
    pub(in crate::app) active_work: usize,
    pub(in crate::app) board_blockers: usize,
    pub(in crate::app) board_active: usize,
    pub(in crate::app) chief_preview: Option<String>,
    pub(in crate::app) snapshot: DockSessionSnapshot,
    pub(in crate::app) tasks_open: bool,
    pub(in crate::app) open_session_menu_id: Option<&'a str>,
    pub(in crate::app) conversation_delete_busy: bool,
    pub(in crate::app) user_menu_open: bool,
    pub(in crate::app) notifications: &'a NotificationCenter,
    pub(in crate::app) theme: ResolvedTheme,
    pub(in crate::app) ui: &'a UiContext,
    pub(in crate::app) i18n: &'a I18n,
    pub(in crate::app) on_action: DockActionHandler,
    pub(in crate::app) creation_enabled: bool,
}

/// Renders the left dock rail with optional top bar slot, scrollable body,
/// footer controls, resize handle, and right edge divider.
pub(in crate::app) fn render_dock(
    mut props: DockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    let top_bar = props.top_bar.take();
    let dock_width = props.dock_width;
    let theme = props.theme;
    let scroll = dock_scroll(&props, window, cx);
    let dock_footer = footer::render_dock_footer(&props);
    let resize_handle = footer::render_dock_resize_handle(&props);

    div()
        .id("dock")
        .w(px(dock_width))
        .flex_shrink_0()
        .h_full()
        .flex()
        .flex_row()
        .bg(theme.dock())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .h_full()
                .flex()
                .flex_col()
                .when_some(top_bar, gpui::ParentElement::child)
                .child(scroll)
                .child(dock_footer),
        )
        .child(resize_handle)
        .child(theme::v_divider())
}

fn dock_scroll(
    props: &DockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<> {
    theme::scroll_area("dock-scroll", &props.theme)
        .a11y_label(props.i18n.t("a11y.scroll_dock"))
        .flex_1()
        .min_h_0()
        .viewport_style(|v| v.flex().flex_col().pt_3().pb_3())
        .child(chief_card::render_chief_assistant_card(props, window, cx))
        .child(chief_card::render_primary_nav(props))
        .child(task_rows::render_task_section(props, window, cx))
        .child(chief_card::render_secondary_nav(props))
}

#[derive(Clone, Copy)]
enum DockIcon {
    Chat,
    NewTask,
    Updates,
    Board,
    Library,
    Creation,
    Memory,
    Skills,
    Personalization,
    Task,
}

impl DockIcon {
    fn render(self) -> theme::icons::Icon {
        match self {
            Self::Chat => theme::icons::message_square(),
            Self::NewTask => theme::icons::square_pen(),
            Self::Updates => theme::icons::bell(),
            Self::Board => theme::icons::layout_grid(),
            Self::Library | Self::Creation => theme::icons::library(),
            Self::Memory => theme::icons::book(),
            Self::Skills => theme::icons::sparkles(),
            Self::Personalization => theme::icons::sliders_horizontal(),
            Self::Task => theme::icons::list_check(),
        }
    }
}

fn body_line_height(theme: ResolvedTheme, window: &Window) -> Pixels {
    window.pixel_snap(theme.multiline_line_height())
}

fn item_row(
    theme: ResolvedTheme,
    id: impl Into<ElementId>,
    label: String,
    selected: bool,
    icon: DockIcon,
) -> theme::InteractiveDiv {
    theme::nav_item(id, label, selected, icon.render(), &theme)
        .rounded(theme.radius_control())
}

fn quiet_row(
    theme: ResolvedTheme,
    id: &'static str,
    label: String,
    selected: bool,
    icon: DockIcon,
) -> theme::InteractiveDiv {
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
        .hover(move |row| row.bg(theme.dock_hover()).text_color(theme.ink()))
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

fn running_dot(id: impl Into<ElementId>, theme: ResolvedTheme) -> AnyElement {
    theme::motion::live_dot(id, theme.status_active(), theme.motion_policy())
}

fn truncated_label() -> Div {
    div()
        .min_w_0()
        .flex_1()
        .overflow_hidden()
        .whitespace_nowrap()
        .truncate()
}

fn on_hover_flag(
    hovered: Entity<bool>,
) -> impl Fn(&bool, &mut Window, &mut App) + 'static {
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
}

fn section_header<F: Fn(&ClickEvent, &mut Window, &mut App) + 'static>(
    props: &DockProps<'_>,
    id: &'static str,
    title_key: &'static str,
    open: bool,
    on_click: F,
    window: &mut Window,
    cx: &mut App,
) -> impl IntoElement + use<F> {
    let theme = props.theme;
    let hovered = window.use_keyed_state(
        SharedString::from(format!("{id}-hovered")),
        cx,
        |_, _| false,
    );
    let row_hovered = *hovered.read(cx);
    let line = body_line_height(theme, window);
    let title = props.i18n.t(title_key);
    let toggle_label = props.i18n.tf(
        if open { "dock.collapse" } else { "dock.expand" },
        &[("name", title.as_str())],
    );
    let is_rtl = props.i18n.locale().is_rtl();

    let header = theme::interactive(id, toggle_label, &theme)
        .mx_2()
        .px(theme.space(8.))
        .py(theme.space(4.))
        .rounded(theme.radius_control())
        .h_flex()
        .gap_2()
        .bg(theme.dock())
        .hover(move |row| row.bg(theme.dock_selected()))
        .on_hover(on_hover_flag(hovered))
        .debug_selector(move || id.into())
        .on_click(on_click)
        .child(
            h_flex()
                .flex_fill()
                .gap(px(4.))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(theme.caption_size())
                        .line_height(line)
                        .text_color(theme.muted())
                        .child(title),
                )
                .when(row_hovered, |label| {
                    let disclosure = if open {
                        theme::icons::chevron_down()
                    } else if is_rtl {
                        theme::icons::chevron_left()
                    } else {
                        theme::icons::chevron_right()
                    };
                    label.child(
                        disclosure.size(px(12.)).text_color(theme.muted()),
                    )
                }),
        );
    div().pt_4().child(header)
}

#[cfg(test)]
mod tests;
