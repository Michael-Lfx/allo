//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, Notice, PillTone, Text, TextRole, Title, TitleLevel,
    filter_chip, interactive, loading_status,
};
use gpui::{
    ClickEvent, Context, Div, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, px,
};

use super::{StudioDesk, is_busy, primary_take, short_title};
use crate::model::{
    AssetCard, SegmentCard, ShotBind, StudioAction, StudioStep,
};

impl StudioDesk {
    pub(super) fn video_retry_bar(
        &self,
        segments: &[SegmentCard],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let failed = segments
            .iter()
            .any(|segment| segment.state.as_ref() == "failed");
        if !failed {
            return div().into_any_element();
        }
        v_flex()
            .w_full()
            .child(self.action_button(
                "studio-retry-failed",
                self.labels.retry_failed.clone(),
                true,
                cx,
                StudioAction::RetryFailed,
            ))
            .into_any_element()
    }

    pub(super) fn video_batch_fold(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.snapshot.segments.is_empty() {
            return div().into_any_element();
        }
        let mut body = v_flex().w_full().min_w_0().gap(px(8.));
        if self.batch_ready {
            body =
                body.child(self.shot_pick_actions(&self.snapshot.segments, cx));
            body = body.child(self.batch_notice(&self.snapshot.segments, cx));
        } else {
            body = body.child(
                Button::new("studio-batch", self.labels.batch.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.batch_ready = true;
                        cx.notify();
                    })),
            );
        }
        self.desk_fold(
            "video-batch".into(),
            self.labels.batch.clone(),
            body,
            cx,
        )
        .into_any_element()
    }

    pub(super) fn shot_filters(&self, cx: &Context<'_, Self>) -> Div {
        let filters = [
            ("all", self.labels.filter_all.clone()),
            ("waiting", self.labels.state_waiting.clone()),
            ("ready", self.labels.shot_filter_ready.clone()),
            ("failed", self.labels.state_failed.clone()),
        ];
        let mut chips = Vec::with_capacity(4);
        for (id, label) in filters {
            let selected = self.shot_filter.as_ref() == id;
            let pick = id.to_string();
            chips.push(
                filter_chip(
                    SharedString::from(format!("studio-shot-filter-{id}")),
                    label,
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.shot_filter = pick.clone().into();
                    cx.notify();
                }))
                .into_any_element(),
            );
        }
        match chips.try_into() {
            Ok(chips) => super::chrome::chip_grid(chips),
            Err(_) => div(),
        }
    }

    pub(super) fn shot_pick_actions(
        &self,
        segments: &[SegmentCard],
        cx: &Context<'_, Self>,
    ) -> Div {
        h_flex()
            .gap(px(8.))
            .flex_wrap()
            .child(
                Button::new(
                    "studio-select-all-shots",
                    self.labels.select_all_shots.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.shot_picks = this
                            .snapshot
                            .segments
                            .iter()
                            .map(|segment| segment.id.to_string())
                            .collect();
                        cx.notify();
                    },
                )),
            )
            .child(
                Button::new(
                    "studio-select-missing",
                    self.labels.select_missing.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.shot_picks = this
                            .snapshot
                            .segments
                            .iter()
                            .filter(|segment| segment.takes.is_empty())
                            .map(|segment| segment.id.to_string())
                            .collect();
                        cx.notify();
                    },
                )),
            )
            .child(
                Button::new(
                    "studio-clear-shots",
                    self.labels.clear_shots.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.shot_picks.clear();
                        cx.notify();
                    },
                )),
            )
            .child(
                Text::new(
                    TextRole::Caption,
                    format!("{} / {}", self.shot_picks.len(), segments.len()),
                )
                .id("studio-shot-pick-count")
                .theme(self.theme),
            )
    }

    pub(super) fn batch_bind_panel(&self, cx: &Context<'_, Self>) -> Div {
        let mut column = v_flex().w_full().gap(px(8.));
        let mut scenes = h_flex().gap(px(8.)).flex_wrap();
        scenes = scenes.child(
            filter_chip(
                "studio-bind-keep",
                self.labels.bind_keep.clone(),
                self.batch_scene.as_ref() == "keep",
                &self.theme,
            )
            .on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.batch_scene = SharedString::from("keep");
                    cx.notify();
                },
            )),
        );
        scenes = scenes.child(
            filter_chip(
                "studio-bind-clear-scene",
                self.labels.bind_clear_scene.clone(),
                self.batch_scene.as_ref() == "clear",
                &self.theme,
            )
            .on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.batch_scene = SharedString::from("clear");
                    cx.notify();
                },
            )),
        );
        for asset in &self.snapshot.assets {
            if asset.kind.as_ref() != "scene" {
                continue;
            }
            let token = format!("set:{}", asset.id);
            let selected = self.batch_scene.as_ref() == token;
            scenes = scenes.child(
                filter_chip(
                    SharedString::from(format!(
                        "studio-bind-scene-{}",
                        asset.id
                    )),
                    asset.name.clone(),
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.batch_scene = token.clone().into();
                        cx.notify();
                    },
                )),
            );
        }
        column = column.child(scenes);
        column = column.child(self.batch_bind_ops("character", cx));
        column = column.child(self.batch_bind_ops("prop", cx));
        column.child(self.action_button(
            "studio-batch-bind-apply",
            self.labels.batch_bind_apply.clone(),
            false,
            cx,
            StudioAction::BatchBind,
        ))
    }

    pub(super) fn batch_bind_ops(
        &self,
        kind: &'static str,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut row = h_flex().gap(px(8.)).flex_wrap();
        for asset in &self.snapshot.assets {
            if asset.kind.as_ref() != kind {
                continue;
            }
            let id = asset.id.to_string();
            let op = self.batch_ops.get(&id).copied();
            let label = match op {
                Some(true) => {
                    format!("{} · {}", asset.name, self.labels.bind_add)
                }
                Some(false) => {
                    format!("{} · {}", asset.name, self.labels.bind_remove)
                }
                None => asset.name.to_string(),
            };
            row = row.child(
                filter_chip(
                    SharedString::from(format!("studio-bind-{kind}-{id}")),
                    label,
                    op.is_some(),
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        match this.batch_ops.get(&id).copied() {
                            None => {
                                this.batch_ops.insert(id.clone(), true);
                            }
                            Some(true) => {
                                this.batch_ops.insert(id.clone(), false);
                            }
                            Some(false) => {
                                this.batch_ops.remove(&id);
                            }
                        }
                        cx.notify();
                    },
                )),
            );
        }
        row
    }

    pub(super) fn batch_notice(
        &self,
        segments: &[SegmentCard],
        cx: &Context<'_, Self>,
    ) -> Notice {
        let seconds: u32 = segments
            .iter()
            .filter_map(|segment| segment.duration.parse::<u32>().ok())
            .sum();
        let balance = self
            .snapshot
            .account
            .balance
            .map_or_else(|| "-".to_string(), |value| value.to_string());
        let summary = format!(
            "{} {} · {seconds} {} · {} · {} · {} {balance}",
            segments.len(),
            self.labels.shots_unit,
            self.labels.seconds,
            self.ratio_text(),
            self.resolution_label(),
            self.labels.balance,
        );
        Notice::new("studio-batch-arm", summary)
            .title(self.labels.batch.clone())
            .bordered()
            .theme(self.theme)
            .trailing(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            "studio-batch-cancel",
                            self.labels.cancel.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.batch_ready = false;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            "studio-batch-confirm",
                            self.labels.confirm.clone(),
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.batch_ready = false;
                                cx.emit(StudioAction::BatchVideo);
                            },
                        )),
                    ),
            )
    }

    pub(super) fn shot_list(
        &self,
        segments: &[SegmentCard],
        selected_id: Option<&str>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut list = v_flex().w_full().gap(px(12.));
        for segment in segments {
            if self.shot_filter.as_ref() != "all"
                && segment.state.as_ref() != self.shot_filter.as_ref()
                && !(self.shot_filter.as_ref() == "waiting"
                    && segment.state.as_ref() != "ready"
                    && segment.state.as_ref() != "failed")
            {
                continue;
            }
            let id = segment.id.to_string();
            let shot = id.clone();
            let mut title = short_title(&segment.title);
            if segment.join.as_ref() == "continue" {
                title = format!("{} {title}", self.labels.continue_shot);
            }
            let selected = selected_id == Some(segment.id.as_ref());
            let (state, _) = self.shot_state_view(segment);
            let pending =
                segment.binds.iter().any(|bind| bind.image_rel.is_none());
            let mut meta = state;
            if pending {
                meta = format!("{meta} · {}", self.labels.ref_pending);
            }
            list = list.child(
                interactive(
                    SharedString::from(format!("shot-{id}")),
                    title.clone(),
                    &self.theme,
                )
                .w_full()
                .max_w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                .overflow_hidden()
                .cursor_pointer()
                .child(self.shot_thumb(segment, &id, selected))
                .child(
                    Text::new(TextRole::Meta, title)
                        .id(SharedString::from(format!("shot-name-{id}")))
                        .theme(self.theme)
                        .truncate(),
                )
                .child(
                    Text::new(TextRole::Caption, meta)
                        .id(SharedString::from(format!("shot-state-{id}")))
                        .theme(self.theme)
                        .truncate(),
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.selected_segment = Some(shot.clone());
                        this.ref_picker_open = false;
                        if this.player.as_ref().is_some_and(|player| {
                            player.inline
                                && !this.snapshot.segments.iter().any(
                                    |segment| {
                                        segment.id.as_ref() == shot
                                            && segment.takes.iter().any(
                                                |take| {
                                                    take.media_rel == player.rel
                                                },
                                            )
                                    },
                                )
                        }) {
                            this.player = None;
                        }
                        if let Some(segment) = this
                            .snapshot
                            .segments
                            .iter()
                            .find(|segment| segment.id.as_ref() == shot)
                            .cloned()
                        {
                            this.sync_shot_editor(&segment, window, cx);
                        }
                        cx.notify();
                    },
                )),
            );
        }
        list
    }

    pub(super) fn shot_thumb(
        &self,
        segment: &SegmentCard,
        id: &str,
        selected: bool,
    ) -> Div {
        let mut frame = div()
            .w(px(super::chrome::RAIL_THUMB_W))
            .max_w(px(super::chrome::RAIL_THUMB_W))
            .min_w(px(super::chrome::RAIL_THUMB_W))
            .h(px(super::chrome::RAIL_THUMB_H))
            .max_h(px(super::chrome::RAIL_THUMB_H))
            .min_h(px(super::chrome::RAIL_THUMB_H))
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .border_1()
            .border_color(if selected {
                self.theme.selected_ink()
            } else {
                self.theme.hairline()
            })
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = primary_take(segment)
            .and_then(|take| take.poster_rel.as_deref())
            .and_then(|rel| self.cached(rel))
        {
            frame = frame.child(super::chrome::fitted_image(
                image,
                super::chrome::RAIL_THUMB_W - 2.,
                super::chrome::RAIL_THUMB_H - 2.,
                gpui::ObjectFit::Contain,
            ));
        } else {
            frame = frame.child(
                Text::new(TextRole::Meta, short_title(&segment.title))
                    .id(SharedString::from(format!("shot-thumb-{id}")))
                    .theme(self.theme),
            );
        }
        if is_busy(&segment.state) {
            frame = frame.child(self.media_caption(
                format!("shot-thumb-busy-{id}"),
                self.labels.state_shooting.clone(),
            ));
        } else if segment.state.as_ref() == "failed" {
            frame = frame.child(self.media_caption(
                format!("shot-thumb-fail-{id}"),
                self.labels.fail_video.clone(),
            ));
        }
        frame
    }

    pub(super) fn shot_script(
        &self,
        segment: Option<&SegmentCard>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(segment) = segment else {
            return v_flex().w_full();
        };
        let id = segment.id.to_string();
        let mut column = v_flex()
            .w_full()
            .min_w_0()
            .flex_none()
            .overflow_hidden()
            .gap(px(16.))
            .child(
                Title::new(TitleLevel::Card, segment.title.clone())
                    .id(SharedString::from(format!("shot-title-{id}")))
                    .theme(self.theme),
            )
            .child(self.field_block(
                self.labels.shot_story.clone(),
                "studio-shot-story",
                self.story_field.clone(),
            ))
            .child(self.field_block(
                self.labels.shot_mood.clone(),
                "studio-shot-mood",
                self.mood_field.clone(),
            ))
            .child(
                Text::new(TextRole::Caption, self.labels.sent_prompt.clone())
                    .id(SharedString::from(format!("shot-prompt-label-{id}")))
                    .theme(self.theme),
            );
        if let Some(editor) = &self.prompt_editor {
            column = column.child(
                div()
                    .w_full()
                    .h(px(180.))
                    .min_h(px(180.))
                    .max_h(px(180.))
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .child(editor.clone()),
            );
        }
        column = column.child(self.field_block(
            self.labels.duration.clone(),
            "studio-shot-duration",
            self.duration_field.clone(),
        ));
        let save_id = id.clone();
        let prompt_id = id.clone();
        column = column.child(
            Button::new(
                SharedString::from(format!("shot-save-{save_id}")),
                self.labels.save_shot.clone(),
            )
            .ghost()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(
                move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::SaveShot(save_id.clone()));
                },
            )),
        );
        column = column.child(
            self.desk_fold(
                format!("shot-prompt-more-{id}"),
                self.labels.regen_prompt.clone(),
                v_flex().w_full().min_w_0().child(
                    Button::new(
                        SharedString::from(format!("shot-prompt-{prompt_id}")),
                        self.labels.regen_prompt.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::GeneratePrompt(
                                prompt_id.clone(),
                            ));
                        },
                    )),
                ),
                cx,
            ),
        );
        let mut refs = self.shot_refs(segment, cx);
        refs = refs.child(
            Button::new("studio-batch-bind", self.labels.batch_bind.clone())
                .ghost()
                .theme(self.theme)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.batch_bind_open = !this.batch_bind_open;
                    cx.notify();
                })),
        );
        if self.batch_bind_open {
            refs = refs.child(self.batch_bind_panel(cx));
        }
        column = column.child(self.desk_fold(
            format!("shot-refs-{id}"),
            self.labels.ref_title.clone(),
            refs,
            cx,
        ));
        column
    }

    pub(super) fn shot_monitor(
        &self,
        segment: Option<&SegmentCard>,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(segment) = segment else {
            return v_flex().flex_1().min_w_0();
        };
        let id = segment.id.to_string();
        let (state, _) = self.shot_state_view(segment);
        let mut column = v_flex()
            .w_full()
            .min_w_0()
            .items_center()
            .overflow_hidden()
            .gap(px(12.))
            .child(
                div()
                    .w_full()
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .justify_center()
                    .child(self.monitor_poster(segment, &id, window, cx)),
            )
            .child(
                Text::new(
                    TextRole::Caption,
                    format!(
                        "{} · {state}",
                        self.duration_label(&segment.duration)
                    ),
                )
                .id(SharedString::from(format!("shot-duration-{id}")))
                .theme(self.theme),
            );
        if !segment.error.is_empty() {
            column = column.child(self.fail_block(
                format!("shot-error-{id}"),
                self.human_card_error(&segment.error, false),
                segment.error.clone(),
                cx,
            ));
        }
        if let Some(task) = self.segment_task(&id) {
            column = column.child(self.task_actions(task, cx));
        } else if segment.state.as_ref() == "failed" {
            let retry_id = id;
            column = column.child(
                Button::new(
                    SharedString::from(format!("shot-retry-{retry_id}")),
                    self.labels.retry_shot.clone(),
                )
                .primary()
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::RetryShot(retry_id.clone()));
                    },
                )),
            );
        }
        if segment.takes.len() > 1 {
            let mut takes =
                h_flex().w_full().justify_center().gap(px(8.)).flex_wrap();
            for (index, take) in segment.takes.iter().enumerate() {
                takes = takes.child(self.take_row(take, index, cx));
            }
            column = column.child(takes);
        }
        column
    }

    pub(super) fn monitor_poster(
        &self,
        segment: &SegmentCard,
        id: &str,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let busy = is_busy(&segment.state);
        let failed = segment.state.as_ref() == "failed";
        let playable = primary_take(segment);
        let media = playable.map(|take| take.media_rel.clone());
        let inline_frame = media
            .as_deref()
            .and_then(|rel| self.inline_player_frame(rel));
        let inline_status = media
            .as_deref()
            .and_then(|rel| self.inline_player_status(rel));
        let poster = playable
            .and_then(|take| take.poster_rel.as_deref())
            .and_then(|rel| self.cached(rel));
        let viewport = window.viewport_size();
        let narrow = viewport.width < px(1100.);
        let (max_w, max_h) = super::chrome::stage_preview_limits(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            self.inspector_open,
            narrow,
        );
        let max_h = (max_h - 36.).max(220.);
        let preview = inline_frame.or(poster);
        let (monitor_w, monitor_h) = preview.as_ref().map_or_else(
            || {
                super::chrome::portrait_box(
                    &self.snapshot.aspect,
                    max_h.min(360.),
                )
            },
            |image| super::chrome::fit_media_box(image, max_w, max_h),
        );
        let mut frame = div()
            .w(px(monitor_w))
            .h(px(monitor_h))
            .max_w(px(monitor_w))
            .max_h(px(monitor_h))
            .max_w_full()
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = preview {
            frame = frame.child(super::chrome::fitted_image(
                image,
                monitor_w,
                monitor_h,
                gpui::ObjectFit::Contain,
            ));
        }
        if busy {
            frame = frame.child(loading_status(
                SharedString::from(format!("shot-ring-{id}")),
                self.labels.state_shooting.clone(),
                &self.theme,
            ));
        } else if failed {
            frame = frame.child(
                self.pill(self.labels.fail_video.clone(), PillTone::Danger),
            );
        } else if let Some((loading, play_failed, playing)) = inline_status {
            if loading {
                frame = frame.child(loading_status(
                    SharedString::from(format!("shot-play-{id}")),
                    self.labels.player_loading.clone(),
                    &self.theme,
                ));
            } else if play_failed {
                frame =
                    frame.child(self.pill(
                        self.labels.player_failed.clone(),
                        PillTone::Danger,
                    ));
            } else if !playing {
                frame = frame.child(
                    self.pill(self.labels.play.clone(), PillTone::Neutral),
                );
            }
        }
        let Some(take) = playable.filter(|_| !busy) else {
            return frame.into_any_element();
        };
        let media = take.media_rel.clone();
        let label = match inline_status {
            Some((_, _, true)) => self.labels.pause.to_string(),
            _ => self.labels.play.to_string(),
        };
        interactive(
            SharedString::from(format!("shot-monitor-{id}")),
            label,
            &self.theme,
        )
        .cursor_pointer()
        .child(frame)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some((loading, play_failed, _)) =
                this.inline_player_status(&media)
            {
                if play_failed {
                    cx.emit(StudioAction::Play(media.clone()));
                    return;
                }
                if loading {
                    return;
                }
                if this.toggle_inline_playback(&media) {
                    cx.notify();
                    return;
                }
            }
            cx.emit(StudioAction::Play(media.clone()));
        }))
        .into_any_element()
    }

    pub(super) fn take_row(
        &self,
        take: &crate::model::TakeCard,
        index: usize,
        cx: &Context<'_, Self>,
    ) -> Div {
        let take_id = take.id.to_string();
        let play_media = take.media_rel.clone();
        let number = index.saturating_add(1);
        let (take_w, take_h) = take
            .poster_rel
            .as_deref()
            .and_then(|rel| self.cached(rel))
            .map_or((120., 68.), |image| {
                super::chrome::fit_media_box(&image, 120., 90.)
            });
        let mut poster = div()
            .w(px(take_w))
            .h(px(take_h))
            .max_w(px(take_w))
            .max_h(px(take_h))
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.canvas())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) =
            take.poster_rel.as_deref().and_then(|rel| self.cached(rel))
        {
            poster = poster.child(super::chrome::fitted_image(
                image,
                take_w,
                take_h,
                gpui::ObjectFit::Contain,
            ));
        } else {
            poster = poster.child(
                Text::new(TextRole::Caption, self.labels.play.clone())
                    .id(SharedString::from(format!("take-poster-{take_id}")))
                    .theme(self.theme),
            );
        }
        let mark = if take.primary {
            self.pill(self.labels.primary.clone(), PillTone::Success)
                .into_any_element()
        } else {
            Text::new(TextRole::Caption, number.to_string())
                .id(SharedString::from(format!("take-index-{take_id}")))
                .theme(self.theme)
                .into_any_element()
        };
        let mut card = v_flex()
            .w(px(140.))
            .overflow_hidden()
            .gap(px(8.))
            .p(px(6.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .child(
                interactive(
                    SharedString::from(format!("take-card-{take_id}")),
                    self.labels.play.to_string(),
                    &self.theme,
                )
                .cursor_pointer()
                .child(poster)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::Play(play_media.clone()));
                    },
                )),
            )
            .child(mark);
        if !take.primary {
            let adopt_id = take_id.clone();
            let delete_id = take_id;
            card = card.child(
                h_flex()
                    .w_full()
                    .gap(px(6.))
                    .flex_wrap()
                    .child(
                        Button::new(
                            SharedString::from(format!("take-{adopt_id}")),
                            self.labels.adopt.clone(),
                        )
                        .ghost()
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::AdoptTake(
                                    adopt_id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("take-del-{delete_id}")),
                            self.labels.delete_take.clone(),
                        )
                        .ghost()
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::DeleteTake(
                                    delete_id.clone(),
                                ));
                            },
                        )),
                    ),
            );
        }
        card
    }

    pub(super) fn shot_refs(
        &self,
        segment: &SegmentCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = segment.id.to_string();
        let suggested = self.suggested_assets(segment);
        let mut column = v_flex().w_full().gap(px(8.));
        let mut head = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                Text::new(
                    TextRole::Caption,
                    format!(
                        "{} {}/{}",
                        self.labels.ref_title,
                        segment.binds.len(),
                        self.snapshot.ref_limit
                    ),
                )
                .id(SharedString::from(format!("shot-ref-title-{id}")))
                .theme(self.theme),
            );
        let mut tools = h_flex().gap(px(6.));
        if !suggested.is_empty() {
            let sync_id = id.clone();
            tools = tools.child(
                Button::new(
                    SharedString::from(format!("shot-sync-{id}")),
                    format!("{} ({})", self.labels.ref_sync, suggested.len()),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::SyncMentions(sync_id.clone()));
                    },
                )),
            );
        }
        tools = tools.child(
            Button::new(
                SharedString::from(format!("shot-pick-{id}")),
                self.labels.ref_add.clone(),
            )
            .ghost()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(
                |this, _: &ClickEvent, _, cx| {
                    this.ref_picker_open = !this.ref_picker_open;
                    cx.notify();
                },
            )),
        );
        head = head.child(tools);
        column = column.child(head);
        if segment.binds.is_empty() && suggested.is_empty() {
            column = column.child(
                Text::new(TextRole::Meta, self.labels.ref_empty.clone())
                    .id(SharedString::from(format!("shot-ref-empty-{id}")))
                    .theme(self.theme)
                    .whitespace_normal(),
            );
        }
        let mut strip = v_flex().w_full().min_w_0().gap(px(8.));
        let mut ready_index = 0_usize;
        for bind in &segment.binds {
            let ready = bind.image_rel.is_some();
            if ready {
                ready_index = ready_index.saturating_add(1);
            }
            strip = strip.child(self.ref_card(
                segment,
                bind,
                ready.then_some(ready_index),
                false,
                cx,
            ));
        }
        for asset in suggested {
            let bind = ShotBind {
                id: asset.id.clone(),
                kind: asset.kind.clone(),
                name: asset.name.clone(),
                image_rel: asset.image_rel.clone(),
                styling_id: None,
                stylings: asset.stylings.clone(),
            };
            strip = strip.child(self.ref_card(segment, &bind, None, true, cx));
        }
        column = column.child(strip);
        if self.ref_picker_open {
            column = column.child(self.ref_picker(segment, cx));
        }
        column
    }

    pub(super) fn ref_card(
        &self,
        segment: &SegmentCard,
        bind: &ShotBind,
        order: Option<usize>,
        suggestion: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        let segment_id = segment.id.to_string();
        let bible_id = bind.id.to_string();
        let name = bind.name.to_string();
        let ready = bind.image_rel.is_some();
        let badge = if suggestion {
            self.labels.ref_unbound.to_string()
        } else if let Some(index) = order {
            format!("图{index}")
        } else {
            self.labels.ref_pending.to_string()
        };
        let card = v_flex()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .p(px(8.))
            .overflow_hidden()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .items_center()
                    .child(
                        div()
                            .w(px(72.))
                            .flex_none()
                            .child(self.ref_thumb(bind, &segment_id)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                Text::new(TextRole::Meta, bind.name.clone())
                                    .id(SharedString::from(format!(
                                        "shot-ref-name-{segment_id}-{bible_id}"
                                    )))
                                    .theme(self.theme)
                                    .truncate(),
                            )
                            .child(
                                Text::new(TextRole::Caption, badge)
                                    .id(SharedString::from(format!(
                                        "shot-ref-badge-{segment_id}-{bible_id}"
                                    )))
                                    .theme(self.theme)
                                    .truncate(),
                            ),
                    ),
            );
        let mut actions = h_flex().w_full().min_w_0().gap(px(4.)).flex_wrap();
        let mention_segment = segment_id.clone();
        actions = actions.child(
            filter_chip(
                SharedString::from(format!(
                    "shot-ref-at-{segment_id}-{bible_id}"
                )),
                "@",
                false,
                &self.theme,
            )
            .on_click(cx.listener(
                move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::InsertMention(format!(
                        "{mention_segment}|{name}"
                    )));
                },
            )),
        );
        if bind.kind.as_ref() == "character" {
            let voice_segment = segment_id.clone();
            let voice_name = bind.name.to_string();
            actions = actions.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-ref-voice-{segment_id}-{bible_id}"
                    )),
                    "#",
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::InsertVoice(format!(
                            "{voice_segment}|{voice_name}"
                        )));
                    },
                )),
            );
        }
        if !suggestion && !bind.stylings.is_empty() {
            let default_segment = segment_id.clone();
            let default_bible = bible_id.clone();
            actions = actions.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-styling-default-{segment_id}-{bible_id}"
                    )),
                    self.labels.styling_default.clone(),
                    bind.styling_id.is_none(),
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::PickShotStyling(format!(
                            "{default_segment}|{default_bible}|"
                        )));
                    },
                )),
            );
            for styling in &bind.stylings {
                let styling_id = styling.id.to_string();
                let pick_segment = segment_id.clone();
                let pick_bible = bible_id.clone();
                let on =
                    bind.styling_id.as_deref() == Some(styling.id.as_ref());
                actions = actions.child(
                    filter_chip(
                        SharedString::from(format!(
                            "shot-styling-{segment_id}-{styling_id}"
                        )),
                        styling.name.clone(),
                        on,
                        &self.theme,
                    )
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::PickShotStyling(format!(
                                "{pick_segment}|{pick_bible}|{styling_id}"
                            )));
                        },
                    )),
                );
            }
        }
        if suggestion {
            let bind_segment = segment_id.clone();
            let bind_bible = bible_id.clone();
            actions = actions.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-ref-bind-{segment_id}-{bible_id}"
                    )),
                    self.labels.ref_add.clone(),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ToggleBind(format!(
                            "{bind_segment}|{bind_bible}"
                        )));
                    },
                )),
            );
        } else {
            let remove_segment = segment_id.clone();
            let remove_bible = bible_id.clone();
            actions = actions.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-ref-remove-{segment_id}-{bible_id}"
                    )),
                    self.labels.ref_remove.clone(),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ToggleBind(format!(
                            "{remove_segment}|{remove_bible}"
                        )));
                    },
                )),
            );
        }
        if !ready {
            let goto = bible_id.clone();
            actions = actions.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-ref-goto-{segment_id}-{bible_id}"
                    )),
                    self.labels.ref_goto.clone(),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.selected_asset = Some(goto.clone());
                        cx.emit(StudioAction::SelectStep(StudioStep::Assets));
                    },
                )),
            );
        }
        card.child(actions)
    }

    pub(super) fn ref_thumb(&self, bind: &ShotBind, segment_id: &str) -> Div {
        let mut frame = div()
            .w(px(72.))
            .h(px(72.))
            .max_w(px(72.))
            .max_h(px(72.))
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(rel) = bind.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(super::chrome::fitted_image(
                image,
                72.,
                72.,
                gpui::ObjectFit::Cover,
            ));
        } else {
            frame = frame.child(
                Text::new(TextRole::Caption, self.kind_label(&bind.kind))
                    .id(SharedString::from(format!(
                        "shot-ref-kind-{segment_id}-{}",
                        bind.id
                    )))
                    .theme(self.theme),
            );
        }
        frame
    }

    pub(super) fn ref_picker(
        &self,
        segment: &SegmentCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut row = h_flex().w_full().gap(px(6.)).flex_wrap();
        for asset in &self.snapshot.assets {
            if segment
                .binds
                .iter()
                .any(|bind| bind.id.as_ref() == asset.id.as_ref())
            {
                continue;
            }
            let segment_id = segment.id.to_string();
            let bible_id = asset.id.to_string();
            row = row.child(
                filter_chip(
                    SharedString::from(format!(
                        "shot-pick-{segment_id}-{bible_id}"
                    )),
                    asset.name.clone(),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ToggleBind(format!(
                            "{segment_id}|{bible_id}"
                        )));
                    },
                )),
            );
        }
        v_flex().w_full().gap(px(6.)).child(row)
    }

    pub(super) fn suggested_assets<'a>(
        &'a self,
        segment: &SegmentCard,
    ) -> Vec<&'a AssetCard> {
        self.snapshot
            .assets
            .iter()
            .filter(|asset| {
                if segment
                    .binds
                    .iter()
                    .any(|bind| bind.id.as_ref() == asset.id.as_ref())
                {
                    return false;
                }
                let token = format!("@{}", asset.name);
                segment.prompt.contains(&token)
                    || (asset.name.chars().count() >= 2
                        && segment.story.contains(asset.name.as_ref()))
            })
            .collect()
    }
}
