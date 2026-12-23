//! Infinite-canvas viewport rendering, pan drag-threshold gesture tracking,
//! cursor-anchored wheel zoom, and `PrepaintBounds` responsive measurement for
//! [`super::TeamCanvasView`].

use flowy_ui as theme;
use flowy_ui::Clickable as _;
use gpui::{
    Animation, AnimationExt, AnyElement, Context, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, ScrollDelta,
    ScrollEvent, div, prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;

use super::TeamCanvasEvent;
use super::canvas_view::TeamCanvasView;
use super::edge_layer::TeamTreeEdgeElement;
use super::layout::{
    CanvasPoint, CanvasRect, CanvasVisibilityPlan, DRAG_THRESHOLD_PX,
    TeamEdgeGeometry, TeamNodeId, TeamTreeLayout,
};
use super::scene::{ProjectedScene, TeamCanvasScene};

#[derive(Clone, Copy, Debug)]
pub(in crate::team) struct CanvasDragState {
    origin: CanvasPoint,
    last: CanvasPoint,
    moved_beyond_threshold: bool,
}

impl TeamCanvasView {
    pub(in crate::team) fn begin_drag(&mut self, position: Point<Pixels>) {
        let pt = CanvasPoint::new(f32::from(position.x), f32::from(position.y));
        self.suppress_next_click = false;
        self.drag_state = Some(CanvasDragState {
            origin: pt,
            last: pt,
            moved_beyond_threshold: false,
        });
    }

    pub(in crate::team) fn update_drag(
        &mut self,
        event: &MouseMoveEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(mut drag) = self.drag_state else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.drag_state = None;
            return;
        }
        let pos = CanvasPoint::new(
            f32::from(event.position.x),
            f32::from(event.position.y),
        );
        let dx_total = pos.x - drag.origin.x;
        let dy_total = pos.y - drag.origin.y;
        if !drag.moved_beyond_threshold
            && dx_total.hypot(dy_total) > DRAG_THRESHOLD_PX
        {
            drag.moved_beyond_threshold = true;
            self.suppress_next_click = true;
        }
        if drag.moved_beyond_threshold {
            let step_dx = pos.x - drag.last.x;
            let step_dy = pos.y - drag.last.y;
            self.camera.pan_by(step_dx, step_dy);
            cx.notify();
        }
        drag.last = pos;
        self.drag_state = Some(drag);
    }

    pub(in crate::team) fn end_drag(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(drag) = self.drag_state.take()
            && drag.moved_beyond_threshold
        {
            self.suppress_next_click = true;
            cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
            cx.notify();
        }
    }

    pub(super) fn clamp_session_scroll(&mut self, bounds: CanvasRect) {
        let top = 0.0_f32;
        let bottom = bounds.bottom().mul_add(
            -self.camera.zoom,
            f32::from(self.viewport_bounds.size.height) - 20.,
        );
        self.camera.pan_y = self.camera.pan_y.clamp(bottom.min(top), top);
    }

    pub(in crate::team) fn handle_wheel(
        &mut self,
        event: &ScrollEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if self.session_members
            && !event.modifiers.control
            && !event.modifiers.platform
        {
            let delta = event.delta.pixel_delta(px(40.));
            let dy = f32::from(delta.y);
            if dy.abs() > f32::EPSILON
                && let Some(layout) = self.current_layout()
            {
                let before = self.camera.pan_y;
                self.camera.pan_y += dy;
                self.clamp_session_scroll(layout.content_bounds);
                if (self.camera.pan_y - before).abs() > f32::EPSILON {
                    self.camera.user_adjusted = true;
                    cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
                    cx.notify();
                }
            }
            cx.stop_propagation();
            return;
        }
        let dy = match event.delta {
            ScrollDelta::Lines(lines) => lines.y,
            ScrollDelta::Pixels(pixels) => f32::from(pixels.y) / 40.0,
        };
        if dy.abs() <= f32::EPSILON {
            return;
        }
        let factor = dy.mul_add(0.12, 1.0).clamp(0.75, 1.3);
        let cursor = CanvasPoint::new(
            f32::from(event.position.x),
            f32::from(event.position.y),
        );
        let origin = self.viewport_origin();
        self.zoom_at_point(cursor, origin, factor);
        cx.stop_propagation();
        cx.emit(TeamCanvasEvent::CameraChanged(self.camera));
        cx.notify();
    }

    pub(in crate::team) fn render_tree_viewport(
        &self,
        scene: &TeamCanvasScene,
        projected: &ProjectedScene,
        layout: &TeamTreeLayout,
        vis: &CanvasVisibilityPlan,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let origin = CanvasPoint::new(0.0, 0.0);
        let selected = self.selected.as_ref();

        let visible_edges: Vec<(TeamEdgeGeometry, bool)> = vis
            .visible_edge_indices
            .iter()
            .filter_map(|&idx| layout.edges.get(idx))
            .map(|edge| {
                let is_sel = selected == Some(&edge.target);
                (edge.clone(), is_sel)
            })
            .collect();

        let edge_layer = div()
            .debug_selector(|| "team-canvas-edges".to_owned())
            .absolute()
            .inset_0()
            .child(TeamTreeEdgeElement {
                edges: visible_edges,
                camera: self.camera,
                theme: t,
            });

        let world_layer = div()
            .id("team-canvas-viewport")
            .debug_selector(|| "team-canvas-viewport".to_owned())
            .role(Role::Region)
            .aria_label(self.labels.canvas_region_label.clone())
            .relative()
            .flex_1()
            .min_w_0()
            .min_h(px(80.))
            .w_full()
            .h_full()
            .bg(t.canvas())
            .overflow_hidden()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|view, event: &MouseDownEvent, _, _| {
                    view.begin_drag(event.position);
                }),
            )
            .on_mouse_move(cx.listener(
                |view, event: &MouseMoveEvent, _, cx| {
                    view.update_drag(event, cx);
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| {
                    view.end_drag(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|view, _: &MouseUpEvent, _, cx| {
                    view.end_drag(cx);
                }),
            )
            .on_scroll(cx.listener(|view, event: &ScrollEvent, _, cx| {
                view.handle_wheel(event, cx);
            }));
        let mut tree = div().absolute().inset_0().child(edge_layer);

        if vis.show_root
            && let Some(root) = &layout.root
        {
            let sr = self.camera.world_rect_to_screen(root.rect, origin);
            tree = tree.child(self.render_root_node(
                scene,
                projected,
                sr,
                selected == Some(&TeamNodeId::Root),
                cx,
            ));
        }

        for &child_idx in &vis.visible_child_indices {
            let Some(placed) = layout.children.get(child_idx) else {
                continue;
            };
            let sr = self.camera.world_rect_to_screen(placed.rect, origin);
            let is_sel = selected == Some(&placed.id);
            match &placed.id {
                TeamNodeId::Member(_) => {
                    if let Some(member_idx) = placed.member_index
                        && let Some(member) =
                            projected.visible_members.get(member_idx)
                    {
                        tree = tree.child(
                            self.render_member_node(member, sr, is_sel, cx),
                        );
                    }
                }
                TeamNodeId::IdleCluster => {
                    tree = tree.child(self.render_idle_cluster_node(
                        &projected.folded_idle,
                        sr,
                        is_sel,
                        cx,
                    ));
                }
                TeamNodeId::Root => {}
            }
        }

        if !self.session_members && vis.offscreen_active_count > 0 {
            let label = format!(
                "{} ({}) · {}",
                self.labels.offscreen_active_prefix,
                vis.offscreen_active_count,
                self.labels.locate_offscreen_label,
            );
            tree = tree.child(
                div().absolute().top(px(10.)).right(px(10.)).child(
                    theme::Button::new("team-canvas-locate-offscreen", label)
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.locate_offscreen_activity(cx);
                        })),
                ),
            );
        }

        // Fade the expanded layer as a unit so edges and hit targets never diverge.
        let layer = if self.session_members
            && self.idle_expanded
            && crate::view::effective_motion_policy(t.motion_policy(), cx)
                == theme::MotionPolicy::Full
        {
            tree.with_animation(
                "team-session-expand",
                Animation::new(theme::motion::FAST_FADE)
                    .with_easing(theme::motion::entrance()),
                |layer, progress| {
                    layer.opacity(0.35_f32.mul_add(progress, 0.65))
                },
            )
            .into_any_element()
        } else {
            tree.into_any_element()
        };
        let weak = cx.entity().downgrade();
        theme::PrepaintBounds::new(
            world_layer.child(layer).test_support(),
            move |bounds, cx| {
                let next_w = f32::from(bounds.size.width);
                let next_h = f32::from(bounds.size.height);
                let next_ox = f32::from(bounds.origin.x);
                let next_oy = f32::from(bounds.origin.y);
                if next_w < 160.0 || next_h < 80.0 {
                    return;
                }
                let _ = weak.update(cx, |view, cx| {
                    let old_w = f32::from(view.viewport_bounds.size.width);
                    let old_h = f32::from(view.viewport_bounds.size.height);
                    let old_ox = f32::from(view.viewport_bounds.origin.x);
                    let old_oy = f32::from(view.viewport_bounds.origin.y);
                    let changed = !view.viewport_measured
                        || (old_w - next_w).abs() > 1.0
                        || (old_h - next_h).abs() > 1.0
                        || (old_ox - next_ox).abs() > 1.0
                        || (old_oy - next_oy).abs() > 1.0;
                    if changed {
                        let prev_layout = view.current_layout();
                        view.viewport_bounds = bounds;
                        view.viewport_measured = true;
                        view.container_width_px = next_w;
                        if let Some(next_layout) = view.current_layout()
                            && next_layout.root.is_some()
                        {
                            if !view.camera.user_adjusted {
                                view.fit_tree(
                                    next_layout.content_bounds,
                                    false,
                                );
                            } else if let Some(prev) = prev_layout.as_ref() {
                                view.preserve_camera_after_layout(
                                    prev,
                                    &next_layout,
                                );
                                // A taller viewport can expose space past the last row
                                // even when the tree itself did not shrink.
                                if view.session_members
                                    && next_h > old_h
                                    && view.camera.pan_y < 0.
                                {
                                    view.clamp_session_scroll(
                                        next_layout.content_bounds,
                                    );
                                }
                            }
                        }
                        cx.notify();
                    }
                });
            },
        )
        .into_any_element()
    }
}
