//! Shared Studio popover anchoring layout, notice banner, surface drawer
//! support predicate, and single-receipt owner formatting.

use flowy_agent::{AcceptedMessage, AgentHandle};
use flowy_i18n::I18n;
use flowy_ui::{self as theme, ResolvedTheme, UiContext};
use gpui::{
    AnyElement, App, Bounds, Div, IntoElement, Pixels, SharedString, Stateful,
    div, prelude::*, px,
};

use crate::panel::StudioSurface;

/// Returns whether the right-hand workspace drawer may mount alongside
/// `surface`.
#[must_use]
pub const fn surface_supports_drawer(surface: StudioSurface) -> bool {
    matches!(surface, StudioSurface::Home | StudioSurface::Chat)
}

/// Renders the inline workspace status notice banner when a notice key is set.
#[must_use]
pub fn render_notice_banner(
    notice: Option<&'static str>,
    i18n: &I18n,
    theme: ResolvedTheme,
) -> Option<Stateful<Div>> {
    let notice = notice?;
    let message = i18n.t(notice);
    Some(
        div()
            .id("studio-notice")
            .role(gpui::Role::Status)
            .aria_label(message.clone())
            .px(theme.space(32.))
            .py(theme.space(8.))
            .font(theme::ui_font())
            .text_size(theme.body_size())
            .text_color(theme.muted())
            .child(crate::selectable::label(message)),
    )
}

/// Where a queued receipt belongs, in the user's words.
#[must_use]
pub fn resolve_receipt_owner(
    agent: &AgentHandle,
    receipt: &AcceptedMessage,
    i18n: &I18n,
) -> String {
    match receipt.session_hint.as_deref() {
        None => i18n.t("chat.pending_unassigned"),
        Some(hint) if Some(hint) == agent.active_session_id().as_deref() => {
            i18n.t("chat.pending_here")
        }
        Some(hint) => agent
            .list_sessions()
            .into_iter()
            .find(|session| session.id == hint)
            .map(|session| crate::ports::redact_trace_text(&session.title))
            .filter(|title| !title.trim().is_empty())
            .unwrap_or_else(|| i18n.t("chat.bg_tasks_other_chats")),
    }
}

/// Computes `(open_above, max_height_px)` for composer toolbar popovers so they
/// sit `6px` above (or below) their own trigger button without clipping at
/// viewport edges.
fn popover_above_metrics(
    bounds: Bounds<Pixels>,
    workspace_height_px: f32,
    max_height_px: f32,
) -> (bool, f32) {
    const ICON_GAP: f32 = 6.0;
    const EDGE_MARGIN: f32 = 8.0;
    let space_above =
        (f32::from(bounds.top()) - EDGE_MARGIN - ICON_GAP).max(0.0);
    let space_below = if workspace_height_px > 120.0 {
        (workspace_height_px
            - f32::from(bounds.bottom())
            - EDGE_MARGIN
            - ICON_GAP)
            .max(0.0)
    } else {
        max_height_px
    };
    let open_above = space_above >= 160.0 || space_above >= space_below;
    let max_h = if open_above {
        space_above.min(max_height_px).max(48.0)
    } else {
        space_below.min(max_height_px).max(48.0)
    };
    (open_above, max_h)
}

/// Computes the clamped vertical height budget available for an anchored
/// composer popover (`+`, workspace picker, or model menu).
#[must_use]
pub fn composer_popover_max_height(
    ui: &UiContext,
    anchor_id: &str,
    workspace_height_px: f32,
    max_height_px: f32,
    cx: &App,
) -> f32 {
    ui.overlays.read(cx).anchor_bounds(anchor_id).map_or(
        max_height_px,
        |bounds| {
            popover_above_metrics(bounds, workspace_height_px, max_height_px).1
        },
    )
}

/// Anchors composer toolbar popovers (`+`, workspace picker, model menu)
/// tightly `6px` directly above their own trigger icon buttons with compact
/// max height so they never float high above the composer card or clip at
/// the top edge.
#[expect(
    clippy::too_many_arguments,
    reason = "anchored composer popover requires explicit layout, theme, and overlay host parameters"
)]
#[must_use]
pub fn composer_trigger_popover_above(
    id: &'static str,
    anchor_id: &'static str,
    anchor_missing_override: bool,
    workspace_height_px: f32,
    max_height_px: f32,
    content: impl IntoElement,
    rtl: bool,
    ui: &UiContext,
    theme: ResolvedTheme,
    cx: &App,
) -> AnyElement {
    const ICON_GAP: f32 = 6.0;
    const EDGE_MARGIN: f32 = 8.0;
    let host = ui.overlays.read(cx);
    let anchor_missing =
        anchor_missing_override || host.anchor_bounds(anchor_id).is_none();
    if anchor_missing {
        let overlay_host = ui.overlays.downgrade();
        let scope = SharedString::from(id);
        return theme::PrepaintBounds::new(div().id(id), move |_, cx| {
            let _ = overlay_host.update(cx, |_, cx| {
                cx.emit(theme::OverlayEvent::CloseRequested {
                    scope: scope.clone(),
                    reason: theme::CloseReason::AnchorRemoved,
                });
            });
        })
        .into_any_element();
    }
    let Some(bounds) = host.anchor_bounds(anchor_id) else {
        return div().id(id).into_any_element();
    };
    // Only the keyboard scope changes on hover. Keep the outer panel and its
    // entrance spring mounted while the memory submenu opens and closes.
    let memory_open = id == crate::dialogue_memory::MEMORY_PICKER_POPOVER_ID;
    let panel_id = if memory_open { "composer-add-menu" } else { id };
    let focus = host.popup_focus().filter(|_| !memory_open);
    let (open_above, max_h) =
        popover_above_metrics(bounds, workspace_height_px, max_height_px);
    let position = if open_above {
        if rtl {
            gpui::point(bounds.right(), bounds.top())
        } else {
            gpui::point(bounds.left(), bounds.top())
        }
    } else if rtl {
        gpui::point(bounds.right(), bounds.bottom())
    } else {
        gpui::point(bounds.left(), bounds.bottom())
    };
    let anchor = if open_above && rtl {
        gpui::Anchor::BottomRight
    } else if open_above {
        gpui::Anchor::BottomLeft
    } else if rtl {
        gpui::Anchor::TopRight
    } else {
        gpui::Anchor::TopLeft
    };
    let offset = gpui::point(
        px(0.),
        if open_above {
            px(-ICON_GAP)
        } else {
            px(ICON_GAP)
        },
    );
    let outside_host = ui.overlays.downgrade();
    let outside_scope = SharedString::from(id);
    let mut panel = div()
        .id(panel_id)
        .debug_selector(move || panel_id.to_owned())
        .key_context("FlowyPopover")
        .occlude()
        .max_h(px(max_h))
        .when_some(focus, |panel, focus| {
            panel.track_focus(&focus).tab_stop(true)
        })
        .on_mouse_down_out(move |event, _, cx| {
            if bounds.contains(&event.position) {
                return;
            }
            let _ = outside_host.update(cx, |_, cx| {
                cx.emit(theme::OverlayEvent::CloseRequested {
                    scope: outside_scope.clone(),
                    reason: theme::CloseReason::Outside,
                });
            });
            cx.stop_propagation();
        })
        .child(content);
    let travel_y = if open_above { 6.0_f32 } else { -6.0_f32 };
    let animated = if crate::motion::travel_scale(theme.motion_policy()) > 0.0 {
        gpui::AnimationExt::with_spring(
            panel,
            SharedString::from(format!("{panel_id}-spring")),
            gpui::SpringAnimation::new(crate::motion::spring_snappy())
                .to(1.0_f32)
                .from(0.0_f32),
            move |el, phase| {
                let remain = 1.0 - phase;
                el.opacity(phase.clamp(0.0, 1.0))
                    .relative()
                    .top(px(travel_y * remain))
            },
        )
        .into_any_element()
    } else {
        panel = panel.opacity(1.0);
        panel.into_any_element()
    };
    gpui::deferred(
        gpui::anchored()
            .anchor(anchor)
            .position(position)
            .offset(offset)
            .snap_to_window_with_margin(px(EDGE_MARGIN))
            .child(animated),
    )
    .into_any_element()
}

/// Composes the outer `#workspace` shell container (`#workspace-center`,
/// optional top chrome, drawer, active popover, and resize capture overlay)
/// wrapped in `PrepaintBounds` measurement.
pub struct StudioWorkspaceFrame {
    pub top_bar: Option<AnyElement>,
    pub notice_banner: Option<AnyElement>,
    pub content: AnyElement,
    pub drawer: Option<AnyElement>,
    pub drawer_overlay: bool,
    pub popover: Option<AnyElement>,
    pub resize_capture: Option<AnyElement>,
    pub theme: ResolvedTheme,
}

pub fn render_studio_workspace_frame(
    frame: StudioWorkspaceFrame,
    on_bounds: impl Fn(Bounds<Pixels>, &mut App) + 'static,
) -> impl IntoElement {
    let center_col = div()
        .id("workspace-center")
        .debug_selector(|| "workspace-center".to_owned())
        .flex_1()
        .min_w_0()
        .h_full()
        .flex()
        .flex_col()
        .children(frame.top_bar)
        .children(frame.notice_banner)
        .child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .child(frame.content),
        );
    let (docked_drawer, overlay_drawer) = if frame.drawer_overlay {
        (
            None,
            frame.drawer.map(|el| {
                div()
                    // Keep the drawer element path stable when crossing the overlay breakpoint.
                    .debug_selector(|| "drawer-workbench-overlay".to_owned())
                    .absolute()
                    .top_0()
                    .right_0()
                    .bottom_0()
                    .occlude()
                    .shadow_lg()
                    .child(el)
                    .into_any_element()
            }),
        )
    } else {
        (frame.drawer, None)
    };
    let workspace = div()
        .id("workspace")
        .flex_1()
        .min_w_0()
        .h_full()
        .bg(frame.theme.canvas())
        .text_color(frame.theme.ink())
        .relative()
        .flex()
        .flex_row()
        .child(center_col)
        .children(docked_drawer)
        .children(overlay_drawer)
        .children(frame.popover)
        .children(frame.resize_capture);
    theme::PrepaintBounds::new(workspace, on_bounds)
}

#[cfg(test)]
mod tests {
    use super::surface_supports_drawer;
    use crate::panel::StudioSurface;

    #[test]
    fn drawer_only_renders_on_home_and_chat_surfaces() {
        assert!(surface_supports_drawer(StudioSurface::Home));
        assert!(surface_supports_drawer(StudioSurface::Chat));
        assert!(!surface_supports_drawer(StudioSurface::Board));
    }
}
