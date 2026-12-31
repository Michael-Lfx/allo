//! Shot-level canvas: pan, zoom, prompt, take, retake.

use flowy_ui::prelude::*;
use flowy_ui::{Button, TextAreaField};
use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{VideoDesk, fitted_image};
use crate::model::VideoAction;

impl VideoDesk {
    pub(super) fn render_canvas(
        &mut self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return div().into_any_element();
        };
        let shot = workspace
            .shots
            .iter()
            .find(|shot| shot.idx == workspace.selected_shot)
            .cloned();
        let zoom = self.canvas_zoom.clamp(0.2, 2.0);
        let node_w = 180. * zoom;
        let node_h = 240. * zoom;
        self.ensure_canvas_nodes(shot.as_ref(), node_w, node_h);
        let planning = workspace.planning;
        let mut board = self
            .card("shot-canvas", self.labels.title.clone())
            .w_full()
            .h(px(320.))
            .rounded(px(12.))
            .bg(self.theme.card())
            .overflow_hidden()
            .relative()
            .on_click(cx.listener(|this, _, _, cx| {
                this.canvas_focus = true;
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.canvas_focus = true;
                    if this.canvas_node.is_none() {
                        this.canvas_drag = Some((
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                        ));
                    }
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(
                |this, event: &MouseMoveEvent, _, cx| {
                    let x = f32::from(event.position.x);
                    let y = f32::from(event.position.y);
                    if let Some(node) = this.canvas_node.clone() {
                        if let Some((last_x, last_y)) = this.canvas_drag {
                            let entry = this
                                .canvas_nodes
                                .entry(node)
                                .or_insert((0.0, 0.0));
                            entry.0 += x - last_x;
                            entry.1 += y - last_y;
                            this.canvas_drag = Some((x, y));
                            cx.notify();
                        }
                    } else if let Some((last_x, last_y)) = this.canvas_drag {
                        this.canvas_x += x - last_x;
                        this.canvas_y += y - last_y;
                        this.canvas_drag = Some((x, y));
                        cx.notify();
                    }
                },
            ))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    this.canvas_drag = None;
                    this.canvas_node = None;
                }),
            );
        if let Some(shot) = &shot {
            for (index, reference) in shot.refs.iter().enumerate() {
                let id = format!("ref-{index}");
                let (nx, ny) = self.node_pos(&id);
                let path = reference.clone();
                let mut node = div()
                    .id(("shot-ref-node", index))
                    .absolute()
                    .left(px(self.canvas_x + nx))
                    .top(px(self.canvas_y + ny))
                    .w(px(72. * zoom))
                    .rounded(px(8.))
                    .overflow_hidden()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(
                            move |this, event: &MouseDownEvent, _, cx| {
                                cx.stop_propagation();
                                this.canvas_focus = true;
                                this.canvas_node = Some(id.clone());
                                this.canvas_drag = Some((
                                    f32::from(event.position.x),
                                    f32::from(event.position.y),
                                ));
                                cx.notify();
                            },
                        ),
                    );
                if let Some(image) = self.images.get(reference) {
                    node = node.child(fitted_image(
                        image.clone(),
                        72. * zoom,
                        72. * zoom,
                    ));
                }
                node = node.child(
                    Button::new(
                        SharedString::from(format!("unbind-{index}")),
                        self.labels.unbind_ref.clone(),
                    )
                    .theme(self.theme)
                    .disabled(planning)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::UnbindShotRef(path.clone()));
                        },
                    )),
                );
                board = board.child(node);
                let edge_x = 72.0_f32.mul_add(zoom, self.canvas_x + nx);
                let edge_y = 36.0_f32.mul_add(zoom, self.canvas_y + ny);
                let edge_w = self.canvas_x + self.node_pos("image").0
                    - 72.0_f32.mul_add(zoom, nx);
                board = board.child(edge_bar(
                    edge_x,
                    edge_y,
                    edge_w,
                    self.theme.muted(),
                ));
            }
            let (ix, iy) = self.node_pos("image");
            if let Some(image) = self.images.get(&shot.image) {
                board = board.child(
                    div()
                        .id("shot-image-node")
                        .absolute()
                        .left(px(self.canvas_x + ix))
                        .top(px(self.canvas_y + iy))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(
                                |this, event: &MouseDownEvent, _, cx| {
                                    cx.stop_propagation();
                                    this.canvas_focus = true;
                                    this.canvas_node = Some("image".into());
                                    this.canvas_drag = Some((
                                        f32::from(event.position.x),
                                        f32::from(event.position.y),
                                    ));
                                    cx.notify();
                                },
                            ),
                        )
                        .child(fitted_image(image.clone(), node_w, node_h)),
                );
            }
            let (vx, vy) = self.node_pos("video");
            board = board.child(edge_bar(
                self.canvas_x + ix + node_w,
                self.canvas_y + iy + node_h / 2.0,
                vx - (ix + node_w),
                self.theme.muted(),
            ));
            let mut video = div()
                .id("shot-video-node")
                .absolute()
                .left(px(self.canvas_x + vx))
                .top(px(self.canvas_y + vy))
                .w(px(node_w))
                .h(px(node_h))
                .rounded(px(8.))
                .bg(self.theme.canvas())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.canvas_focus = true;
                        this.canvas_node = Some("video".into());
                        this.canvas_drag = Some((
                            f32::from(event.position.x),
                            f32::from(event.position.y),
                        ));
                        cx.notify();
                    }),
                )
                .child(
                    div()
                        .p(px(8.))
                        .text_color(self.theme.ink())
                        .child(SharedString::from(shot.title.clone())),
                );
            if flowy_core::fs::is_file(&shot.video)
                && let Some(image) =
                    self.images.get(&self.snapshot.player_frame)
            {
                video =
                    video.child(fitted_image(image.clone(), node_w, node_h));
            }
            board = board.child(video);
        }
        let mut takes = h_flex().gap(px(8.));
        if let Some(shot) = &shot {
            for take in &shot.takes {
                takes = takes.child(
                    Button::new(
                        SharedString::from(format!("take-{take}")),
                        take.clone(),
                    )
                    .theme(self.theme)
                    .toggled(shot.current_take == *take)
                    .disabled(planning)
                    .on_click(cx.listener({
                        let take = take.clone();
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::SelectTake(take.clone()));
                        }
                    })),
                );
            }
        }
        let mut mentions = h_flex().gap(px(8.));
        if let Some(shot) = &shot {
            for (index, _) in shot.refs.iter().enumerate() {
                let mention = u32::try_from(index).unwrap_or(0);
                mentions = mentions.child(
                    Button::new(
                        SharedString::from(format!("shot-mention-{index}")),
                        format!("@图片{}", index + 1),
                    )
                    .theme(self.theme)
                    .disabled(planning)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::InsertShotMention(mention));
                        },
                    )),
                );
            }
        }
        let mut col = v_flex().gap(px(8.)).child(board);
        if planning {
            col = col.child(
                div()
                    .text_color(self.theme.muted())
                    .child(self.labels.planning_locked.clone()),
            );
        }
        let duration = shot.as_ref().map_or(8, |item| item.duration_secs);
        let mut duration_row = h_flex().gap(px(4.));
        for secs in [4_u32, 6, 8, 10, 12, 15] {
            duration_row = duration_row.child(
                Button::new(
                    SharedString::from(format!("shot-dur-{secs}")),
                    format!("{secs}s"),
                )
                .theme(self.theme)
                .toggled(duration == secs)
                .disabled(planning)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::PatchShotDuration(secs));
                })),
            );
        }
        col.child(TextAreaField::new("shot-prompt", "", self.prompt.clone()))
            .child(mentions)
            .child(takes)
            .child(duration_row)
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            "shot-save",
                            self.labels.save_prompt.clone(),
                        )
                        .theme(self.theme)
                        .disabled(planning)
                        .on_click(cx.listener(
                            |this, _, _, cx| {
                                let text = this.prompt_text(cx);
                                cx.emit(VideoAction::PatchPrompt(text));
                            },
                        )),
                    )
                    .child(
                        Button::new("shot-bind", self.labels.bind_ref.clone())
                            .theme(self.theme)
                            .disabled(planning)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::BindShotRef);
                            })),
                    )
                    .child(
                        Button::new("shot-retake", self.labels.retake.clone())
                            .theme(self.theme)
                            .disabled(planning)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::Retake);
                            })),
                    )
                    .child(
                        Button::new(
                            "shot-defer",
                            self.labels.retake_following.clone(),
                        )
                        .theme(self.theme)
                        .disabled(planning)
                        .on_click(cx.listener(
                            |_, _, _, cx| {
                                cx.emit(VideoAction::RetakeFollowing);
                            },
                        )),
                    )
                    .child(
                        Button::new("shot-ok", self.labels.approve.clone())
                            .primary()
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::ApproveShot);
                            })),
                    )
                    .child(
                        Button::new("canvas-zoom-in", "+")
                            .theme(self.theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.canvas_zoom =
                                    (this.canvas_zoom + 0.1).min(2.0);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("canvas-zoom-out", "-")
                            .theme(self.theme)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.canvas_zoom =
                                    (this.canvas_zoom - 0.1).max(0.2);
                                cx.notify();
                            })),
                    ),
            )
            .child(div().text_color(self.theme.muted()).child(
                SharedString::from(format!("zoom {:.1}", self.canvas_zoom)),
            ))
            .into_any_element()
    }

    fn ensure_canvas_nodes(
        &mut self,
        shot: Option<&crate::model::ShotCard>,
        node_w: f32,
        _node_h: f32,
    ) {
        let Some(shot) = shot else {
            return;
        };
        for index in 0..shot.refs.len() {
            let id = format!("ref-{index}");
            let row = f32::from(u16::try_from(index).unwrap_or(0));
            self.canvas_nodes
                .entry(id)
                .or_insert_with(|| (24.0, row.mul_add(96.0, 24.0)));
        }
        self.canvas_nodes
            .entry("image".into())
            .or_insert((140.0, 36.0));
        self.canvas_nodes
            .entry("video".into())
            .or_insert_with(|| (node_w.mul_add(1.0, 188.0), 36.0));
    }

    fn node_pos(&self, id: &str) -> (f32, f32) {
        self.canvas_nodes.get(id).copied().unwrap_or((24.0, 24.0))
    }
}

fn edge_bar(x: f32, y: f32, width: f32, color: gpui::Rgba) -> impl IntoElement {
    div()
        .absolute()
        .left(px(x))
        .top(px(y))
        .w(px(width.max(8.)))
        .h(px(2.))
        .bg(color)
}
