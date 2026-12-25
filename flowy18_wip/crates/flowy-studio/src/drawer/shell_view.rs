//! Right-hand workbench drawer shell: responsive width clamp, drag-mutexed
//! expand/restore spring (`spring_crit()`), epoch-gated tab transitions, and
//! shared drawer motion/icon helpers.

use std::path::Path;
use std::sync::Arc;

use flowy_agent::FileEntry;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnimationExt, AnyElement, App, Context, ElementId, IntoElement,
    SpringAnimation, Window, div, prelude::*, px,
};

use crate::drawer::workbench::WorkbenchDrawer;
use crate::drawer::{DRAWER_EXPANDED_MAX_W, DrawerTabId, PreviewBody};

pub const DRAWER_DEFAULT_W: f32 = 500.0;
pub const DRAWER_MIN_W: f32 = 280.0;
pub const DRAWER_MAX_W: f32 = 620.0;
pub const MIN_CHAT_W: f32 = 420.0;
/// Pre-drawer main workspace width below which the workbench drawer switches to
/// an overlay layer instead of squishing the chat column.
pub const DRAWER_OVERLAY_THRESHOLD_W: f32 = MIN_CHAT_W + DRAWER_DEFAULT_W;

/// Returns `true` when the measured pre-drawer workspace width is strictly
/// narrower than [`DRAWER_OVERLAY_THRESHOLD_W`] (chat plus default drawer).
#[must_use]
pub const fn should_drawer_overlay(pre_drawer_workspace_w: f32) -> bool {
    pre_drawer_workspace_w > 0.0
        && pre_drawer_workspace_w < DRAWER_OVERLAY_THRESHOLD_W
}

/// Active view scope inside the Workspace Files section of the Workbench Hub.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliverablesFilterMode {
    #[default]
    Latest,
    All,
}

/// Source scope for the files listed inside the Workbench Hub so background
/// refreshes update live latest results without overwriting a user's pinned
/// historical turn snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliverablesSource {
    Latest(Vec<FileEntry>),
    TurnSnapshot(Vec<FileEntry>),
}

#[cfg(test)]
impl DeliverablesSource {
    #[must_use]
    pub const fn files(&self) -> &[FileEntry] {
        match self {
            Self::Latest(files) | Self::TurnSnapshot(files) => files.as_slice(),
        }
    }
}

/// Preferred drawer width clamped to [`DRAWER_MIN_W`]..=[`DRAWER_MAX_W`].
#[must_use]
pub const fn clamp_drawer_preferred(w: f32) -> f32 {
    w.clamp(DRAWER_MIN_W, DRAWER_MAX_W)
}

/// Maps a persisted drawer preference onto the measured workspace width so the
/// chat column stays at least [`MIN_CHAT_W`] (`420px`) wide.
#[must_use]
pub fn compute_drawer_width(workspace_w: f32, preferred: f32) -> f32 {
    if workspace_w <= 0.0 {
        return DRAWER_DEFAULT_W;
    }
    let preferred = clamp_drawer_preferred(preferred);
    let available = (workspace_w - MIN_CHAT_W).max(DRAWER_MIN_W);
    preferred.min(available)
}

/// Computes the rendered drawer width honoring expanded mode while strictly
/// clamping against [`MIN_CHAT_W`] (`420px`) so narrow viewports (`900x640`)
/// never crush the central chat canvas.
#[must_use]
pub fn compute_drawer_width_expanded(
    workspace_w: f32,
    preferred: f32,
    expanded: bool,
) -> f32 {
    if !expanded {
        return compute_drawer_width(workspace_w, preferred);
    }
    if workspace_w <= 0.0 {
        return DRAWER_MAX_W;
    }
    let available = (workspace_w - MIN_CHAT_W).max(DRAWER_MIN_W);
    available.min(DRAWER_EXPANDED_MAX_W)
}

/// Truncated parent directory path, keeping the tail legible in a narrow drawer.
#[must_use]
pub fn short_parent_path(path: &str) -> String {
    let cleaned = crate::ports::display_path_str(path);
    let parent = Path::new(&cleaned)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default();
    const MAX: usize = 42;
    let count = parent.chars().count();
    if count <= MAX {
        return parent.to_owned();
    }
    let tail: String = parent.chars().skip(count - (MAX - 1)).collect();
    format!("\u{2026}{tail}")
}

/// Effective motion policy honoring both theme config and OS/test reduced motion.
#[must_use]
pub fn effective_motion_policy(
    policy: theme::MotionPolicy,
    cx: &App,
) -> theme::MotionPolicy {
    if cx.reduce_motion() {
        theme::MotionPolicy::Reduced
    } else {
        policy
    }
}

/// Keyed bidirectional collapsible container shared across Hub overflow lists
/// and nested Execution Steps cards.
#[derive(gpui::IntoElement)]
pub struct DrawerCollapsibleReveal {
    pub state_key: ElementId,
    pub reveal_id: ElementId,
    pub expanded: bool,
    pub estimated_height: f32,
    pub policy: theme::MotionPolicy,
    pub content: AnyElement,
}

impl gpui::RenderOnce for DrawerCollapsibleReveal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let measured =
            window.use_keyed_state(self.state_key, cx, |_, _| 0.0_f32);
        let policy = effective_motion_policy(self.policy, cx);
        crate::motion::collapsible_reveal(
            self.reveal_id,
            self.expanded,
            measured,
            self.estimated_height,
            policy,
            self.content,
        )
    }
}

impl WorkbenchDrawer {
    #[expect(
        clippy::too_many_arguments,
        reason = "shared tooltip-wrapped icon button used across drawer and modal toolbars"
    )]
    pub fn icon_tooltip_button(
        &self,
        id: impl Into<ElementId>,
        tip_id: impl Into<gpui::SharedString>,
        label: String,
        icon: theme::icons::Icon,
        variant: theme::ControlVariant,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<'_, Self>) + 'static,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let rtl = self.i18n.locale().is_rtl();
        let handler = cx.listener(move |drawer, _event, window, cx| {
            on_click(drawer, window, cx);
        });
        theme::IconButton::new(id, label.clone(), icon)
            .variant(variant)
            .size(theme::ControlSize::Small)
            .on_click(handler)
            .tooltip(tip_id, label, &self.ui, rtl)
            .into_any_element()
    }

    /// Returns the snapshot-synced active session ID without acquiring an
    /// `AgentHandle` lock on render frames; falls back to `self.agent` only
    /// before the first host context sync.
    #[must_use]
    pub fn cached_active_session_id(&self) -> Option<String> {
        match &self.synced_read_context {
            Some(ctx) => ctx.active_session_id.clone(),
            None => self.agent.active_session_id(),
        }
    }

    /// Returns the snapshot-synced workspace root display string without
    /// acquiring an `AgentHandle` lock on render frames.
    #[must_use]
    pub fn cached_workspace_root(
        &self,
        active_session: Option<&str>,
    ) -> Option<String> {
        if let Some(ctx) = &self.synced_read_context {
            return ctx.workspace_root.clone();
        }
        active_session
            .and_then(|sid| self.agent.session_bound_workspace(sid))
            .map(|p| crate::ports::display_path_str(&p.to_string_lossy()))
    }

    /// Shared snapshot-backed child works for the active Router conversation
    /// (`O(1)` `Arc::clone` when synced, avoiding 10k-entry `Vec` copies on
    /// render frames).
    #[must_use]
    pub fn active_session_child_works_shared(
        &self,
    ) -> Arc<[flowy_agent::ChildWorkSummary]> {
        if let Some(ctx) = &self.synced_read_context {
            return Arc::clone(&ctx.child_works);
        }
        let Some(sid) = self.agent.active_session_id() else {
            return Arc::from([]);
        };
        if self.agent.session_role(&sid) == flowy_agent::SessionRole::Router {
            Arc::from(self.agent.child_works(&sid))
        } else {
            Arc::from([])
        }
    }

    pub fn active_drawer_width(&self) -> f32 {
        match self.drawer_resize {
            Some(drag) => compute_drawer_width(
                self.host.workspace_width_px,
                drag.current_width,
            ),
            None => compute_drawer_width_expanded(
                self.host.workspace_width_px,
                self.drawer_width,
                self.drawer_expanded,
            ),
        }
    }

    /// Unified right-hand workbench drawer: pinned Hub (`Deliverables`) plus
    /// dynamic `Steps`, `FilePreview`, and `WorkInspector` tabs.
    pub fn render_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        // Workspace width is sampled continuously on the persistent workspace
        // container, so opening the drawer already knows the real container
        // width on frame 1 with zero wide-toggle flash.
        let drawer_w = self.active_drawer_width();
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let scale = crate::motion::travel_scale(policy);
        let resize_a11y = self.t("a11y.resize_drawer");
        let active_session = self.cached_active_session_id();
        let deliverable_badge_count = self.deliverable_count(cx);

        let showing_team = self.drawer_deck.active().is_team();
        let showing_calls = self.drawer_deck.active()
            == &DrawerTabId::Diagnostics
            && self.diagnostics_drawer.sub_view
                == crate::ports::DiagnosticsSubView::Calls;
        let raw_body = match self.drawer_deck.active() {
            DrawerTabId::Team | DrawerTabId::TeamTask(_) => self.team_view(cx),
            DrawerTabId::Blank | DrawerTabId::Deliverables => {
                self.workbench_hub_view(window, cx)
            }
            DrawerTabId::FilePreview(path) => {
                let path_str = path.to_string_lossy();
                match (&self.preview_state.file, self.preview_state.body()) {
                    (Some(loaded_path), Some(preview))
                        if loaded_path == path_str.as_ref() =>
                    {
                        self.preview_view(loaded_path, preview, window, cx)
                    }
                    _ => self.preview_view(
                        path_str.as_ref(),
                        &PreviewBody::Loading,
                        window,
                        cx,
                    ),
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                if let Some(work) = self
                    .inspected_work_cache
                    .get(work_id)
                    .or(self.inspected_work.as_ref())
                {
                    self.work_inspector_view(work, true, window, cx)
                } else {
                    div()
                        .p(self.theme.space(12.))
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(self.t("drawer.work_no_steps"))
                        .into_any_element()
                }
            }
            DrawerTabId::Steps => div()
                .w_full()
                .flex()
                .flex_col()
                .child(self.hub_context_summary_row(cx))
                .child(self.steps_tab_view(
                    active_session.as_deref(),
                    window,
                    cx,
                ))
                .into_any_element(),
            DrawerTabId::Diagnostics => self.diagnostics_tab_view(window, cx),
        };

        // Transition tab body ONLY on genuine tab changes (`drawer_tab_epoch > 0`),
        // so background file/metadata syncs schedule zero animations.
        let body = if !showing_team && self.drawer_tab_epoch > 0 {
            crate::motion::view_transition_reveal(
                ("drawer-tab-body", self.drawer_tab_epoch),
                self.drawer_tab_dir,
                policy,
                raw_body,
            )
        } else {
            raw_body
        };

        let sheet_core = div()
            .id("drawer-workbench")
            .debug_selector(|| "drawer-workbench".to_owned())
            .h_full()
            .flex()
            .flex_row()
            .bg(self.theme.dock())
            .child(theme::h_resize_handle(
                "drawer-resize",
                resize_a11y,
                &self.theme,
                cx.listener(|drawer, event: &gpui::MouseDownEvent, _, cx| {
                    drawer.begin_drawer_resize(event.position, cx);
                }),
                cx.listener(|drawer, event: &gpui::ClickEvent, _, cx| {
                    if event.click_count() >= 2 {
                        cx.stop_propagation();
                        drawer.reset_drawer_width(cx);
                    }
                }),
            ))
            .child(theme::v_divider())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(self.drawer_top_bar(
                        drawer_w,
                        deliverable_badge_count,
                        window,
                        cx,
                    ))
                    .child(if showing_team {
                        div()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .child(body)
                            .into_any_element()
                    } else {
                        theme::scroll_area("drawer-scroll", &self.theme)
                            .when(
                                matches!(
                                    self.drawer_deck.active(),
                                    DrawerTabId::WorkInspector(_)
                                ),
                                |area| {
                                    area.track_scroll(&self.inspector_scroll)
                                },
                            )
                            .when(showing_calls, |area| {
                                area.track_scroll(
                                    &self.diagnostics_drawer.calls_scroll,
                                )
                            })
                            .a11y_label(
                                self.t("a11y.scroll_deliverables_drawer"),
                            )
                            .flex_1()
                            .min_h_0()
                            .child(body)
                            .into_any_element()
                    }),
            );

        // Strictly mutex width spring with manual resize drag: dragging tracks
        // the pointer 1:1 without spring lag, while expand/restore glides via
        // critically damped `spring_crit()` with zero overshoot.
        let sized_sheet: AnyElement = if self.drawer_resize.is_some()
            || scale <= 0.0
        {
            sheet_core.w(px(drawer_w)).into_any_element()
        } else {
            sheet_core
                .with_spring(
                    ("drawer-workbench-width", self.drawer_width_spring_epoch),
                    SpringAnimation::new(crate::motion::spring_crit())
                        .to(drawer_w)
                        .with_epsilon(0.5),
                    |el, width| el.w(px(width.max(DRAWER_MIN_W))),
                )
                .into_any_element()
        };

        let animated: AnyElement = if scale <= 0.0 {
            sized_sheet
        } else {
            div()
                .h_full()
                .flex_none()
                .child(sized_sheet)
                .with_spring(
                    "drawer-workbench-enter",
                    SpringAnimation::new(crate::motion::spring_sheet())
                        .to(1.0_f32)
                        .from(0.0_f32),
                    move |drawer, phase| {
                        drawer
                            .opacity(phase.clamp(0.0, 1.0))
                            .relative()
                            .left(px(32.0 * scale * (1.0 - phase)))
                    },
                )
                .into_any_element()
        };

        div()
            .id("drawer-workbench-host")
            .h_full()
            .flex_none()
            .child(animated)
    }
}
