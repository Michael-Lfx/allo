//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use std::collections::HashSet;

use flowy_ui::prelude::*;
use flowy_ui::{Button, ControlSize, EmptyState, Text, TextRole, filter_chip};
use gpui::{
    ClickEvent, Context, Div, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, px,
};

use super::{StudioDesk, primary_take, short_title};
use crate::model::{StudioAction, StudioStep};

impl StudioDesk {
    pub(super) fn export_step(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.snapshot.segments.is_empty() {
            return self.step_block(
                "studio-export-block",
                self.labels.board_first.clone(),
                self.labels.goto_video.clone(),
                StudioStep::Video,
                cx,
            );
        }
        let mut column = v_flex().w_full().gap(px(16.));
        if self.snapshot.films.is_empty() {
            if let Some(preview) = self.episode_shot_preview(cx) {
                column = column.child(preview);
            }
            column = column.child(
                v_flex().w_full().items_center().py(px(12.)).child(
                    EmptyState::new(
                        self.labels.export_empty.clone(),
                        self.labels.guide_export.clone(),
                    )
                    .theme(self.theme),
                ),
            );
        } else {
            column = column.child(self.film_list(cx));
        }
        column.into_any_element()
    }

    fn episode_shot_preview(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let take =
            self.snapshot.segments.iter().rev().find_map(primary_take)?;
        let poster = take
            .poster_rel
            .clone()
            .unwrap_or_else(|| take.media_rel.clone());
        let (width, height) = self.cached(&poster).map_or_else(
            || (320., 180.),
            |image| super::chrome::fit_media_box(&image, 360., 220.),
        );
        let media = take.media_rel.clone();
        let play = media.clone();
        Some(
            v_flex()
                .w_full()
                .items_center()
                .gap(px(12.))
                .child(
                    flowy_ui::interactive(
                        "studio-export-shot-preview",
                        self.labels.play.clone(),
                        &self.theme,
                    )
                    .cursor_pointer()
                    .overflow_hidden()
                    .child(self.media_frame_fit(
                        &poster,
                        &self.labels.play,
                        width,
                        height,
                        gpui::ObjectFit::Contain,
                    ))
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::Play(play.clone()));
                        },
                    )),
                )
                .child(
                    Button::new(
                        "studio-export-shot-play",
                        self.labels.play.clone(),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::Play(media.clone()));
                        },
                    )),
                )
                .into_any_element(),
        )
    }

    pub(super) fn film_list(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.films.is_empty() {
            return div().into_any_element();
        }
        let mut card = h_flex().w_full().flex_wrap().gap(px(16.)).items_start();
        for (index, film) in self.snapshot.films.iter().enumerate() {
            let (label, tone) = self.film_view(&film.status);
            let rel = film.rel.to_string();
            let poster = film
                .poster_rel
                .clone()
                .unwrap_or_else(|| film.rel.to_string());
            let (poster_w, poster_h) =
                super::chrome::episode_poster_box(&self.snapshot.aspect);
            let scale = (220. / poster_w.max(1.)).min(160. / poster_h.max(1.));
            let poster_w = (poster_w * scale).round().max(1.);
            let poster_h = (poster_h * scale).round().max(1.);
            let poster_frame = self.media_frame_fit(
                &poster,
                &self.snapshot.aspect,
                poster_w,
                poster_h,
                gpui::ObjectFit::Contain,
            );
            let play = rel;
            let delete_id = film.id.to_string();
            let can_delete = film.status.as_ref() != "running";
            let mut tile = v_flex()
                .w(px(220.))
                .gap(px(8.))
                .overflow_hidden()
                .items_center()
                .child(
                    flowy_ui::interactive(
                        SharedString::from(format!("film-poster-{}", film.id)),
                        self.labels.play.clone(),
                        &self.theme,
                    )
                    .cursor_pointer()
                    .overflow_hidden()
                    .child(poster_frame)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            if !play.is_empty() {
                                cx.emit(StudioAction::Play(play.clone()));
                            }
                        },
                    )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Text::new(
                                TextRole::Body,
                                (index.saturating_add(1)).to_string(),
                            )
                            .id(SharedString::from(format!(
                                "film-index-{}",
                                film.id
                            )))
                            .theme(self.theme),
                        )
                        .child(self.pill(label, tone)),
                );
            if can_delete {
                tile = tile.child(
                    Button::new(
                        SharedString::from(format!("film-del-{delete_id}")),
                        self.labels.delete_film.clone(),
                    )
                    .ghost()
                    .size(ControlSize::Small)
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::DeleteFilm(
                                delete_id.clone(),
                            ));
                        },
                    )),
                );
            }
            card = card.child(tile);
        }
        card.into_any_element()
    }

    pub(super) fn export_picks(&self, cx: &Context<'_, Self>) -> Div {
        let ready = self.ready_shot_ids();
        let selected = self.export_ids();
        let mut column = v_flex()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .gap(px(8.))
            .child(
                Text::new(TextRole::Caption, self.labels.export_pick.clone())
                    .id("studio-export-pick")
                    .theme(self.theme),
            );
        column = column.child(
            self.desk_fold(
                "export-pick-actions".into(),
                self.labels.select_ready.clone(),
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            "studio-export-all",
                            self.labels.select_ready.clone(),
                        )
                        .ghost()
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.export_picks = None;
                                cx.notify();
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            "studio-export-clear",
                            self.labels.clear_pick.clone(),
                        )
                        .ghost()
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| {
                                this.export_picks = Some(HashSet::new());
                                cx.notify();
                            },
                        )),
                    ),
                cx,
            ),
        );
        let mut chips = h_flex().w_full().min_w_0().gap(px(8.)).flex_wrap();
        for segment in &self.snapshot.segments {
            if !ready.iter().any(|id| id == segment.id.as_ref()) {
                continue;
            }
            let id = segment.id.to_string();
            let on = selected.iter().any(|pick| pick == &id);
            chips = chips.child(
                filter_chip(
                    SharedString::from(format!("studio-export-{id}")),
                    short_title(&segment.title),
                    on,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        let mut picks =
                            this.export_picks.clone().unwrap_or_else(|| {
                                this.ready_shot_ids().into_iter().collect()
                            });
                        if !picks.insert(id.clone()) {
                            picks.remove(&id);
                        }
                        this.export_picks = Some(picks);
                        cx.notify();
                    },
                )),
            );
        }
        column.child(chips)
    }
}
