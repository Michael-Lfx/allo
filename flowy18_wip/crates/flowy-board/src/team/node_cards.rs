//! Toolbar and tree-node card builders (root, member, idle-cluster) for
//! [`super::TeamCanvasView`].

use flowy_agent::ChildWorkState;
use flowy_ui as theme;
use flowy_ui::{Clickable as _, FixedWidth as _};
use gpui::{
    Animation, AnimationExt, AnyElement, ClickEvent, Context, FontWeight,
    SharedString, div, prelude::*, px,
};

use super::canvas_view::{TeamCanvasView, ZOOM_STEP_FACTOR};
use super::edge_layer::{lane_card_colors, stage_pill_colors};
use super::layout::CanvasRect;
use super::scene::{
    ProjectedMember, ProjectedScene, TeamCanvasScene, TeamWorkLane,
};

fn group_summary(folded: &[ProjectedMember]) -> String {
    use ChildWorkState::{Completed, Delivered, Idle, Stopped};
    [Idle, Completed, Delivered, Stopped]
        .into_iter()
        .filter_map(|state| {
            let mut matching = folded.iter().filter(|m| m.node.state == state);
            let first = matching.next()?;
            Some(format!(
                "{} {}",
                first.node.short_status,
                1 + matching.count()
            ))
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

impl TeamCanvasView {
    pub(in crate::team) fn render_toolbar(
        &self,
        scene: &TeamCanvasScene,
        projected: &ProjectedScene,
        offscreen: usize,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let stage_label = self.labels.stage_label(projected.stage).to_owned();
        let (stage_bg, stage_fg) = stage_pill_colors(projected.stage, t);
        let zoom_pct =
            format!("{}%", (self.camera.zoom * 100.0).round() as i32);

        let mut left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .font(theme::ui_font())
                    .text_size(t.body_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.ink())
                    .child(scene.task.title.clone()),
            )
            .child(
                theme::StatusPill::new(stage_label)
                    .compact()
                    .colors(stage_bg, stage_fg),
            );

        if let Some(project) = &scene.task.project {
            left = left.child(
                theme::StatusPill::new(project.formatted_label())
                    .compact()
                    .colors(t.soft(), t.muted()),
            );
        }
        if scene.task.unassigned_task {
            left = left.child(
                theme::StatusPill::new(
                    self.labels.unassigned_task_badge.clone(),
                )
                .compact()
                .colors(t.soft(), t.muted()),
            );
        }

        let counters = if self.session_members {
            String::new()
        } else {
            format!(
                "{} {} · {} {} · {} {}",
                scene.task.step_count,
                self.labels.steps_unit,
                scene.task.active_job_count,
                self.labels.jobs_unit,
                projected.available_file_count,
                self.labels.files_unit,
            )
        };

        let mut right = div().flex_none().flex().items_center().gap(px(4.));
        if !self.session_members {
            right = right.child(
                div()
                    .debug_selector(|| "team-canvas-counters".to_owned())
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .pr(px(4.))
                    .child(counters),
            );
        }

        if projected.should_draw_tree {
            if !self.session_members && self.can_collapse(projected) {
                right = right.child(
                    theme::Button::new(
                        "team-canvas-fold-idle",
                        self.labels.idle_group_collapse_label.clone(),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .on_click(cx.listener(
                        |view, _, _, cx| {
                            view.toggle_idle_group(cx);
                        },
                    )),
                );
            }
            right = right
                .child(
                    theme::IconButton::new(
                        "team-canvas-zoom-out",
                        self.labels.zoom_out_label.clone(),
                        theme::icons::minus().size(px(13.)),
                    )
                    .framed()
                    .extent(px(28.))
                    .variant(theme::ControlVariant::Secondary)
                    .on_click(cx.listener(
                        |view, _, _, cx| {
                            view.zoom_by_factor(1.0 / ZOOM_STEP_FACTOR, cx);
                        },
                    )),
                )
                .when(
                    !self.session_members || self.container_width_px >= 370.,
                    |bar| {
                        bar.child(
                            div()
                                .debug_selector(|| {
                                    "team-canvas-zoom-readout".to_owned()
                                })
                                .px(px(4.))
                                .text_size(t.helper_size())
                                .text_color(t.muted())
                                .child(zoom_pct),
                        )
                    },
                )
                .child(
                    theme::IconButton::new(
                        "team-canvas-zoom-in",
                        self.labels.zoom_in_label.clone(),
                        theme::icons::plus().size(px(13.)),
                    )
                    .framed()
                    .extent(px(28.))
                    .variant(theme::ControlVariant::Secondary)
                    .on_click(cx.listener(
                        |view, _, _, cx| {
                            view.zoom_by_factor(ZOOM_STEP_FACTOR, cx);
                        },
                    )),
                )
                .child(
                    theme::IconButton::new(
                        "team-canvas-fit",
                        self.labels.fit_view_label.clone(),
                        theme::icons::maximize().size(px(13.)),
                    )
                    .framed()
                    .extent(px(28.))
                    .variant(theme::ControlVariant::Secondary)
                    .on_click(cx.listener(
                        |view, _, _, cx| {
                            view.fit_to_content(cx);
                        },
                    )),
                )
                .child(
                    theme::IconButton::new(
                        "team-canvas-reset",
                        self.labels.reset_view_label.clone(),
                        theme::icons::refresh_cw().size(px(13.)),
                    )
                    .framed()
                    .extent(px(28.))
                    .variant(theme::ControlVariant::Secondary)
                    .on_click(cx.listener(
                        |view, _, _, cx| {
                            view.reset_camera(cx);
                        },
                    )),
                );
        }

        if self.session_members && projected.should_draw_tree {
            let mut heading = div().w_full().flex().items_center().gap(px(4.));
            let mut controls = div().w_full().flex().items_center().gap(px(4.));
            if !projected.folded_idle.is_empty() || self.can_collapse(projected)
            {
                let (label, icon) = if self.idle_expanded {
                    (
                        &self.labels.collapse_members_label,
                        theme::icons::chevron_up(),
                    )
                } else {
                    (
                        &self.labels.idle_group_expand_hint,
                        theme::icons::chevron_down(),
                    )
                };
                let toggle = div()
                    .debug_selector(|| "team-canvas-fold-idle".to_owned())
                    .flex_none()
                    .w(px(138.))
                    .child(
                        theme::Button::new(
                            "team-canvas-fold-idle",
                            label.clone(),
                        )
                        .icon(icon.size(px(14.)))
                        .primary()
                        .full_width()
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(
                            |view, _, _, cx| view.toggle_idle_group(cx),
                        )),
                    );
                if self.container_width_px < 320. {
                    heading = heading.child(toggle);
                } else {
                    controls = controls.child(toggle);
                }
            }
            controls = controls.child(div().flex_1().min_w_0());
            if offscreen > 0 {
                let label = format!(
                    "{} ({}) · {}",
                    self.labels.offscreen_active_prefix,
                    offscreen,
                    self.labels.locate_offscreen_label
                );
                controls = controls.child(
                    theme::IconButton::new(
                        "team-canvas-locate-offscreen",
                        label,
                        theme::icons::search().size(px(14.)),
                    )
                    .framed()
                    .extent(px(28.))
                    .on_click(cx.listener(
                        |view, _, _, cx| view.locate_offscreen_activity(cx),
                    )),
                );
            }
            return div()
                .w_full()
                .flex_none()
                .px(px(8.))
                .py(px(8.))
                .bg(t.card())
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(heading.child(left.overflow_hidden()))
                .child(controls.child(right.debug_selector(|| {
                    "team-canvas-camera-controls".to_owned()
                })))
                .into_any_element();
        }

        div()
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(t.card())
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(left)
            .child(right)
            .into_any_element()
    }

    pub(in crate::team) fn render_root_node(
        &self,
        scene: &TeamCanvasScene,
        projected: &ProjectedScene,
        rect: CanvasRect,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let status = if self.session_members && projected.executing_count == 0 {
            self.labels.stage_label(projected.stage).to_owned()
        } else {
            scene.root_status.clone()
        };
        let a11y = format!(
            "{} · {} · {}",
            self.labels.root_role_badge, scene.root_label, status
        );
        let card = theme::interactive("team-node-root", a11y, &t)
            .debug_selector(|| "team-node-root".to_owned())
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .px(px(10.))
            .py(if self.session_members && self.camera.zoom < 1. {
                px(4.)
            } else {
                px(8.)
            })
            .rounded(t.radius_card())
            .border_1()
            .border_color(if selected {
                t.selected_ink()
            } else {
                t.control_border()
            })
            .bg(if selected { t.selected_bg() } else { t.card() })
            .when(!selected, |row| {
                row.hover(move |s| {
                    s.bg(t.hover_bg()).border_color(t.control_border_hover())
                })
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(theme::ui_font())
                            .text_size(if self.session_members {
                                t.body_size()
                            } else {
                                t.helper_size()
                            })
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink())
                            .child(scene.root_label.clone()),
                    )
                    .child(
                        theme::StatusPill::new(
                            self.labels.root_role_badge.clone(),
                        )
                        .compact()
                        .colors(t.soft(), t.muted()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(status),
            )
            .on_click(cx.listener(|view, event: &ClickEvent, _, cx| {
                view.select_root(event, cx);
            }));

        card.into_any_element()
    }

    pub(in crate::team) fn render_member_node(
        &self,
        member: &ProjectedMember,
        rect: CanvasRect,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let node = &member.node;
        let (pill_bg, pill_fg, border) = lane_card_colors(member.lane, t);
        let status_text = if !node.short_status.trim().is_empty() {
            node.short_status.clone()
        } else if node.state == ChildWorkState::Queued {
            self.labels.queued_badge.clone()
        } else {
            self.lane_fallback_label(member.lane).to_owned()
        };
        let secondary = node
            .blocker_reason
            .as_deref()
            .or(node.activity_hint.as_deref())
            .or(node.evidence_badge.as_deref())
            .unwrap_or("")
            .to_owned();
        let a11y = if secondary.is_empty() {
            format!("{} · {}", member.disambiguated_title, status_text)
        } else {
            format!(
                "{} · {} · {}",
                member.disambiguated_title, status_text, secondary
            )
        };
        let work_key = node.key.clone();
        let detail_available = node.detail_available;
        let selector_id = format!("team-node-member-{}", node.key.work_id);
        let element_id = SharedString::from(format!(
            "team-node-member:{}:{}",
            node.key.root_session_id, node.key.work_id
        ));

        let title = div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .font(theme::ui_font())
            .text_size(if self.session_members {
                t.body_size()
            } else {
                t.helper_size()
            })
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(t.ink())
            .child(member.disambiguated_title.clone());
        let status = theme::StatusPill::new(status_text)
            .compact()
            .colors(pill_bg, pill_fg);
        let hint = div()
            .min_w_0()
            .overflow_hidden()
            .whitespace_nowrap()
            .truncate()
            .text_size(t.helper_size())
            .text_color(t.muted())
            .child(secondary);
        let row = div().w_full().flex().items_center().gap(px(6.));
        let (first, second) = if self.session_members {
            // Keep the full card width for the member's name, even when a
            // translated state label is longer than the name itself.
            (
                title.w_full(),
                row.child(status.text_size(t.helper_size()))
                    .child(hint.flex_1()),
            )
        } else {
            (row.child(title.flex_1()).child(status), hint.w_full())
        };
        let card = theme::interactive(element_id, a11y, &t)
            .debug_selector(move || selector_id)
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .px(px(10.))
            .py(if self.session_members && self.camera.zoom < 1. {
                px(4.)
            } else {
                px(8.)
            })
            .rounded(t.radius_tile())
            .border_1()
            .border_color(if selected { t.selected_ink() } else { border })
            .bg(if selected { t.selected_bg() } else { t.card() })
            .when(!selected, |row| {
                row.hover(move |s| {
                    s.bg(t.hover_bg()).border_color(t.control_border_hover())
                })
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(4.))
            .child(first)
            .child(second)
            .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                view.select_member(
                    work_key.clone(),
                    detail_available,
                    event,
                    cx,
                );
            }));

        card.into_any_element()
    }

    pub(in crate::team) fn render_idle_cluster_node(
        &self,
        folded: &[ProjectedMember],
        rect: CanvasRect,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let has_history =
            folded.iter().any(|m| m.lane == TeamWorkLane::History);
        let name = if has_history {
            &self.labels.other_members_title
        } else {
            &self.labels.idle_group_title
        };
        let title = format!("{name} ({})", folded.len());
        let hint = &self.labels.idle_group_expand_hint;
        let (summary, a11y) = if has_history {
            let summary = group_summary(folded);
            let a11y = format!("{title} · {summary} · {hint}");
            (summary, a11y)
        } else {
            (hint.clone(), format!("{title} · {hint}"))
        };
        let card = theme::interactive("team-node-idle-cluster", a11y, &t)
            .debug_selector(|| "team-node-idle-cluster".to_owned())
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .px(px(10.))
            .py(if self.session_members && self.camera.zoom < 1. {
                px(4.)
            } else {
                px(8.)
            })
            .rounded(t.radius_tile())
            .border_1()
            .border_color(if selected {
                t.selected_ink()
            } else {
                t.control_border()
            })
            .bg(if selected { t.selected_bg() } else { t.soft() })
            .when(!selected, |row| {
                row.hover(move |s| {
                    s.bg(t.hover_bg()).border_color(t.control_border_hover())
                })
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_between()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(theme::ui_font())
                            .text_size(if self.session_members {
                                t.body_size()
                            } else {
                                t.helper_size()
                            })
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink())
                            .child(title),
                    )
                    .child(
                        theme::icons::chevron_down()
                            .size(px(12.))
                            .text_color(t.muted()),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(summary),
            )
            .on_click(cx.listener(|view, event: &ClickEvent, _, cx| {
                view.activate_idle_cluster(event, cx);
            }));

        if self.session_members
            && crate::view::effective_motion_policy(t.motion_policy(), cx)
                == theme::MotionPolicy::Full
        {
            return card
                .with_animation(
                    "team-session-group-entry",
                    Animation::new(theme::motion::FAST)
                        .with_easing(theme::motion::entrance()),
                    |card, progress| {
                        card.opacity(0.5_f32.mul_add(progress, 0.5))
                    },
                )
                .into_any_element();
        }
        card.into_any_element()
    }
}
