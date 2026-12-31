//! Short-drama workspace: main column, agent rail, filmstrip, review.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, Text, TextAreaField, TextField, TextRole, Title, TitleLevel,
    scroll_area,
};
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::{VideoDesk, fitted_image};
use crate::model::VideoAction;

impl VideoDesk {
    pub(super) fn render_workspace(
        &mut self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return div().into_any_element();
        };
        h_flex()
            .size_full()
            .min_h_0()
            .child(self.workspace_main(&workspace, cx))
            .when(self.snapshot.rail_open, |row| {
                row.child(self.rail_handle(cx))
                    .child(self.agent_rail(&workspace, cx))
            })
            .into_any_element()
    }

    fn workspace_main(
        &mut self,
        workspace: &crate::model::WorkspaceView,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut col = v_flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .p(px(16.))
            .gap(px(12.))
            .child(self.workspace_bar(workspace, cx))
            .child(
                Title::new(
                    TitleLevel::Page,
                    SharedString::from(workspace.title.clone()),
                )
                .theme(self.theme),
            )
            .child(
                Text::new(
                    TextRole::Meta,
                    SharedString::from(format!(
                        "{} · {} · {}",
                        workspace.workflow, workspace.status, workspace.stage
                    )),
                )
                .theme(self.theme),
            )
            .child(
                Text::new(TextRole::Caption, self.labels.brief.clone())
                    .theme(self.theme),
            )
            .child(
                div().w_full().h(px(96.)).child(
                    TextAreaField::new(
                        "ws-brief",
                        self.labels.brief.clone(),
                        self.brief.clone(),
                    )
                    .height(px(96.))
                    .theme(self.theme),
                ),
            )
            .child(
                Button::new("ws-save-brief", self.labels.save_brief.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(VideoAction::PatchBrief(this.brief_text(cx)));
                        cx.emit(VideoAction::SaveWorkspaceSettings);
                    })),
            );
        if !self.snapshot.notice.is_empty() {
            col = col.child(
                div()
                    .text_color(self.theme.ink())
                    .child(SharedString::from(self.snapshot.notice.clone())),
            );
        }
        col = col.child(
            div()
                .p(px(12.))
                .rounded(px(12.))
                .bg(self.theme.card())
                .text_color(self.theme.ink())
                .child(SharedString::from(if workspace.message.is_empty() {
                    workspace.title.clone()
                } else {
                    workspace.message.clone()
                })),
        );
        if workspace.planning {
            col = col.child(
                div()
                    .text_color(self.theme.ink())
                    .child(SharedString::from(workspace.message.clone())),
            );
        } else if flowy_core::fs::is_file(&workspace.film)
            || workspace.review_pending
        {
            col = col.child(self.film_player(cx));
        }
        if !workspace.films.is_empty() {
            let mut films = h_flex().gap(px(8.)).flex_wrap();
            for version in &workspace.films {
                let take = *version;
                films = films.child(
                    Button::new(
                        SharedString::from(format!("film-v{take}")),
                        format!("{} {take}", self.labels.films),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::SelectFilm(take));
                        },
                    )),
                );
            }
            col = col.child(films);
        }
        col = col.child(self.filmstrip(workspace, cx));
        if workspace.review_pending {
            col = col.child(self.review_bar(cx));
        }
        if workspace.selected_shot > 0 {
            col = col.child(self.render_canvas(cx));
        }
        if workspace.planning {
            col = col.child(
                div()
                    .text_color(self.theme.muted())
                    .child(self.labels.planning_locked.clone()),
            );
        }
        scroll_area("drama-main", &self.theme)
            .size_full()
            .child(col)
    }

    fn workspace_bar(
        &self,
        workspace: &crate::model::WorkspaceView,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        h_flex()
            .gap(px(8.))
            .flex_wrap()
            .child(
                Button::new("ws-back", self.labels.back.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::BackHome);
                    })),
            )
            .child(TextField::new("ws-title", "", self.title.clone()))
            .child(
                Button::new("ws-rename", self.labels.rename.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let title = this.title.read(cx).value().to_string();
                        cx.emit(VideoAction::Rename(title));
                    })),
            )
            .child(
                Button::new("ws-refresh", self.labels.refresh.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::Refresh);
                    })),
            )
            .child(
                Button::new("ws-rail", self.labels.rail.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ToggleRail);
                    })),
            )
            .child(
                Button::new(
                    "ws-mode",
                    if workspace.render_mode == "continuous" {
                        self.labels.render_continuous.clone()
                    } else {
                        self.labels.render_review.clone()
                    },
                )
                .theme(self.theme)
                .on_click(cx.listener(|this, _, _, cx| {
                    let next = this.snapshot.workspace.as_ref().map_or(
                        "shot_review",
                        |workspace| {
                            if workspace.render_mode == "continuous" {
                                "shot_review"
                            } else {
                                "continuous"
                            }
                        },
                    );
                    cx.emit(VideoAction::SetRenderMode(next.into()));
                })),
            )
            .child(
                Button::new("ws-export", self.labels.export.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::Export);
                    })),
            )
            .child(
                Button::new("ws-publish", self.labels.publish.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::Publish);
                    })),
            )
            .child(
                Button::new("ws-folder", self.labels.open_folder.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::OpenClipFolder);
                    })),
            )
            .child(
                Button::new("ws-delete", self.labels.delete.clone())
                    .theme(self.theme)
                    .on_click({
                        let id = workspace.id.clone();
                        cx.listener(move |_, _, _, cx| {
                            cx.emit(VideoAction::DeleteSession(id.clone()));
                        })
                    }),
            )
    }

    fn film_player(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let landscape = self
            .snapshot
            .workspace
            .as_ref()
            .is_some_and(|workspace| workspace.aspect == "16:9");
        let (width, height) = if self.snapshot.player_fullscreen {
            if landscape {
                (720., 405.)
            } else {
                (405., 720.)
            }
        } else if landscape {
            (480., 270.)
        } else {
            (270., 480.)
        };
        let mut frame = div()
            .w(px(width))
            .h(px(height))
            .rounded(px(16.))
            .bg(self.theme.card())
            .overflow_hidden();
        if let Some(image) = self.images.get(&self.snapshot.player_frame) {
            frame = frame.child(fitted_image(image.clone(), width, height));
        }
        v_flex()
            .gap(px(8.))
            .child(frame)
            .child(self.player_controls(cx))
    }

    fn filmstrip(
        &self,
        workspace: &crate::model::WorkspaceView,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut row = div().flex().flex_row().gap(px(8.));
        for (index, shot) in workspace.shots.iter().enumerate() {
            let idx = shot.idx;
            let mut tile = self
                .card(("shot", index), shot.title.clone())
                .w(px(96.))
                .rounded(px(8.))
                .bg(self.theme.card())
                .overflow_hidden()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::SelectShot(idx));
                }));
            if let Some(image) = self.images.get(&shot.image) {
                tile = tile.child(fitted_image(image.clone(), 96., 128.));
            }
            tile =
                tile.child(div().p(px(4.)).text_color(self.theme.ink()).child(
                    SharedString::from(format!(
                        "{} · {} · {}",
                        shot.idx, shot.status, shot.credits
                    )),
                ));
            row = row.child(tile);
        }
        v_flex()
            .gap(px(8.))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("shot-prev", "‹")
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::ShotPrev);
                            })),
                    )
                    .child(
                        Button::new("shot-next", "›")
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::ShotNext);
                            })),
                    ),
            )
            .child(
                scroll_area("filmstrip", &self.theme)
                    .horizontal()
                    .child(row),
            )
    }

    fn review_bar(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let shot = self
            .snapshot
            .workspace
            .as_ref()
            .map_or(0, |workspace| workspace.selected_shot);
        let total = self
            .snapshot
            .workspace
            .as_ref()
            .map_or(0, |workspace| workspace.shots.len());
        let refs = self
            .snapshot
            .workspace
            .as_ref()
            .and_then(|workspace| {
                workspace
                    .shots
                    .iter()
                    .find(|item| item.idx == workspace.selected_shot)
            })
            .map_or(0, |item| item.refs.len());
        let duration = self
            .snapshot
            .workspace
            .as_ref()
            .and_then(|workspace| {
                workspace
                    .shots
                    .iter()
                    .find(|item| item.idx == workspace.selected_shot)
            })
            .map_or(0, |item| item.duration_secs);
        h_flex()
            .gap(px(8.))
            .child(div().text_color(self.theme.muted()).child(
                SharedString::from(format!(
                    "{shot}/{total} · {duration}s · {refs}"
                )),
            ))
            .child(
                Button::new("rv-ok", self.labels.approve.clone())
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ReviewApprove);
                    })),
            )
            .child(
                Button::new("rv-cont", self.labels.continuous.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ReviewContinuous);
                    })),
            )
            .child(
                Button::new("rv-pause", self.labels.pause.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ReviewPause);
                    })),
            )
    }

    fn rail_handle(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        div()
            .id("rail-handle")
            .w(px(6.))
            .h_full()
            .bg(self.theme.hairline())
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                    this.rail_drag = Some((
                        f32::from(event.position.x),
                        this.snapshot.rail_width,
                    ));
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(
                |this, event: &gpui::MouseMoveEvent, _, cx| {
                    if let Some((start_x, start_w)) = this.rail_drag {
                        let next = (start_w
                            + (start_x - f32::from(event.position.x)))
                        .clamp(240.0, 520.0);
                        this.snapshot.rail_width = next;
                        cx.emit(VideoAction::SetRailWidth(next));
                        cx.notify();
                    }
                },
            ))
            .on_mouse_up(
                gpui::MouseButton::Left,
                cx.listener(|this, _: &gpui::MouseUpEvent, _, _| {
                    this.rail_drag = None;
                }),
            )
    }

    fn agent_rail(
        &self,
        workspace: &crate::model::WorkspaceView,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut col = v_flex()
            .w(px(self.snapshot.rail_width.max(240.)))
            .h_full()
            .p(px(12.))
            .gap(px(8.))
            .bg(self.theme.card())
            .child(div().text_color(self.theme.muted()).child(
                SharedString::from(format!(
                    "{} · {} {}",
                    self.stage_label(&workspace.stage),
                    self.labels.credits,
                    workspace.credits
                )),
            ))
            .child(h_flex().gap(px(8.)).child(
                Button::new("rail-narrow", "−").theme(self.theme).on_click(
                    cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ToggleRail);
                    }),
                ),
            ));
        for line in &workspace.messages {
            col = col.child(
                div()
                    .text_color(self.theme.ink())
                    .child(SharedString::from(line.text.clone())),
            );
        }
        let planning = workspace.planning
            || workspace.status == "planning"
            || workspace.status == "rendering";
        let empty_board = workspace.shots.is_empty();
        let mut actions = h_flex().gap(px(8.)).flex_wrap();
        if planning {
            actions = actions.child(
                Button::new("ag-cancel", self.labels.cancel.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::Cancel);
                    })),
            );
        } else if empty_board {
            actions = actions.child(
                Button::new("ag-plan", self.labels.plan.clone())
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::Plan);
                    })),
            );
        } else if workspace.review_pending {
            actions = actions.child(
                Button::new("ag-approve", self.labels.approve.clone())
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ReviewApprove);
                    })),
            );
        } else {
            actions = actions
                .child(
                    Button::new("ag-render", self.labels.render.clone())
                        .primary()
                        .theme(self.theme)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(VideoAction::Render);
                        })),
                )
                .child(
                    Button::new(
                        "ag-continue",
                        self.labels.continue_run.clone(),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(VideoAction::Continue);
                        },
                    )),
                );
        }
        col.child(
            div()
                .w_full()
                .h(px(4.))
                .rounded(px(2.))
                .bg(self.theme.soft())
                .child(
                    div()
                        .h(px(4.))
                        .w(px(if workspace.status == "succeeded" {
                            224.
                        } else if planning {
                            120.
                        } else if workspace.shots.is_empty() {
                            24.
                        } else {
                            80.
                        }))
                        .rounded(px(2.))
                        .bg(self.theme.ink()),
                ),
        )
        .child(actions)
    }
}

impl VideoDesk {
    fn stage_label(&self, stage: &str) -> SharedString {
        match stage {
            "planning" | "storyboard" => self.labels.stage_storyboard.clone(),
            "rendering" => self.labels.stage_rendering.clone(),
            "film" => self.labels.stage_film.clone(),
            "review" | "awaiting_review" => self.labels.stage_review.clone(),
            _ => self.labels.stage_idea.clone(),
        }
    }
}
