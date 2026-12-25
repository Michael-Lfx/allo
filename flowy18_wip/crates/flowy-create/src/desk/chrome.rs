//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use std::sync::Arc;

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, ModalShell, ModalSize, Notice, PillTone,
    SegmentedControl, SegmentedOption, StatusPill, Text, TextField, TextRole,
    disclosure, loading_status,
};
use gpui::{
    ClickEvent, Context, Div, Entity, IntoElement, ParentElement, RenderImage,
    SharedString, Styled, div, px,
};
use gpui_kit::base::input::InputState;

use super::{StudioDesk, is_busy, primary_take};
use crate::model::{AssetCard, SegmentCard, StudioAction};

impl StudioDesk {
    pub(super) fn asset_task(
        &self,
        asset_id: &str,
    ) -> Option<&crate::model::TaskCard> {
        self.snapshot
            .tasks
            .iter()
            .rev()
            .find(|task| task.asset_id.as_ref() == asset_id)
    }

    pub(super) fn segment_task(
        &self,
        segment_id: &str,
    ) -> Option<&crate::model::TaskCard> {
        self.snapshot
            .tasks
            .iter()
            .rev()
            .find(|task| task.segment_id.as_ref() == segment_id)
    }

    pub(super) fn task_actions(
        &self,
        task: &crate::model::TaskCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let busy = is_busy(&task.stage);
        if !busy && !task.can_recover && !task.can_force && !task.can_cancel {
            return div();
        }
        let id = task.id.to_string();
        let recover = id.clone();
        let force = id.clone();
        let mut row = h_flex().w_full().gap(px(8.)).flex_wrap().items_center();
        if is_busy(&task.stage) {
            row = row.child(
                Text::new(TextRole::Caption, self.stage_copy(&task.stage))
                    .id(SharedString::from(format!("task-stage-{id}")))
                    .theme(self.theme),
            );
        }
        if task.can_recover {
            row = row.child(
                Button::new(
                    SharedString::from(format!("recover-{recover}")),
                    self.labels.retry_shot.clone(),
                )
                .primary()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::Recover(recover.clone()));
                    },
                )),
            );
        }
        if task.can_force {
            row = row.child(
                Button::new(
                    SharedString::from(format!("force-{force}")),
                    self.labels.force_new.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ForceNew(force.clone()));
                    },
                )),
            );
        }
        if task.can_cancel {
            let cancel_id = id;
            row = row.child(
                Button::new(
                    SharedString::from(format!("cancel-{cancel_id}")),
                    self.labels.cancel.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::Cancel(cancel_id.clone()));
                    },
                )),
            );
        }
        row
    }

    pub(super) fn action_button(
        &self,
        id: &'static str,
        label: SharedString,
        primary: bool,
        cx: &Context<'_, Self>,
        event: StudioAction,
    ) -> Button {
        let mut button = Button::new(id, label).theme(self.theme);
        if primary {
            button = button.primary();
        }
        button
            .loading(self.snapshot.busy && primary)
            .disabled(self.snapshot.busy && primary)
            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                cx.emit(event.clone());
            }))
    }

    pub(super) fn notice_banner(&self) -> Option<gpui::AnyElement> {
        if self.snapshot.notice.is_empty() {
            return None;
        }
        Some(
            Notice::new("studio-notice", self.snapshot.notice.clone())
                .bordered()
                .theme(self.theme)
                .into_any_element(),
        )
    }

    pub(super) fn cover_frame(
        &self,
        key: &str,
        fallback: &str,
        width: f32,
        height: f32,
    ) -> Div {
        self.media_frame(key, fallback, width, height)
    }

    pub(super) fn media_frame(
        &self,
        key: &str,
        fallback: &str,
        width: f32,
        height: f32,
    ) -> Div {
        self.media_frame_fit(
            key,
            fallback,
            width,
            height,
            gpui::ObjectFit::Cover,
        )
    }

    pub(super) fn media_frame_fit(
        &self,
        key: &str,
        fallback: &str,
        width: f32,
        height: f32,
        fit: gpui::ObjectFit,
    ) -> Div {
        let width = width.max(1.);
        let height = height.max(1.);
        let mut frame = div()
            .w(px(width))
            .max_w(px(width))
            .min_w(px(width))
            .h(px(height))
            .max_h(px(height))
            .min_h(px(height))
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = self.cached(key) {
            frame = frame.child(fitted_image(image, width, height, fit));
        } else {
            frame = frame.child(
                Text::new(TextRole::Caption, fallback.to_string())
                    .id(SharedString::from(format!("cover-fallback-{key}")))
                    .theme(self.theme),
            );
        }
        frame
    }

    pub(super) fn desk_fold(
        &self,
        key: String,
        title: SharedString,
        body: Div,
        cx: &Context<'_, Self>,
    ) -> Div {
        let expanded = self.fold_open(&key, false);
        let toggle = key.clone();
        let mut column =
            v_flex().w_full().min_w_0().gap(px(8.)).child(disclosure(
                SharedString::from(format!("fold-{key}")),
                title,
                expanded,
                &self.theme,
                cx.listener(move |this, open: &bool, _, cx| {
                    this.set_fold(&toggle, *open, false);
                    cx.notify();
                }),
            ));
        if expanded {
            column = column.child(body);
        }
        column
    }

    pub(super) fn field_block(
        &self,
        hint: SharedString,
        id: &str,
        state: Entity<InputState>,
    ) -> Div {
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(
                Text::new(TextRole::Caption, hint.clone())
                    .id(SharedString::from(format!("{id}-label")))
                    .theme(self.theme),
            )
            .child(
                TextField::new(SharedString::from(id), hint.clone(), state)
                    .placeholder(hint)
                    .theme(self.theme),
            )
    }

    pub(super) fn choice_block(
        &self,
        caption: SharedString,
        id: &str,
        control: impl IntoElement,
    ) -> Div {
        v_flex()
            .gap(px(6.))
            .child(
                Text::new(TextRole::Caption, caption)
                    .id(SharedString::from(id))
                    .theme(self.theme),
            )
            .child(control)
    }

    pub(super) fn pill(
        &self,
        label: impl Into<SharedString>,
        tone: PillTone,
    ) -> StatusPill {
        StatusPill::new(label)
            .tone(tone)
            .compact()
            .theme(self.theme)
    }

    pub(super) fn aspect_control(
        &self,
        cx: &Context<'_, Self>,
    ) -> SegmentedControl {
        let current = self.snapshot.aspect.to_string();
        let mut control = SegmentedControl::new("studio-aspect", &self.theme);
        for label in ["9:16", "16:9", "1:1"] {
            let value = label.to_string();
            let selected = current == label;
            control = control.option(
                SegmentedOption::new(
                    SharedString::from(format!("studio-aspect-{label}")),
                    label,
                )
                .selected(selected)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::PickAspect(value.clone()));
                    },
                )),
            );
        }
        control
    }

    pub(super) fn style_control(
        &self,
        cx: &Context<'_, Self>,
    ) -> SegmentedControl {
        let current = self.snapshot.style.to_string();
        let options = [
            ("ink", self.labels.style_ink.clone()),
            ("daylight", self.labels.style_daylight.clone()),
            ("night", self.labels.style_night.clone()),
        ];
        let mut control = SegmentedControl::new("studio-style", &self.theme);
        for (id, label) in options {
            let value = id.to_string();
            control = control.option(
                SegmentedOption::new(
                    SharedString::from(format!("studio-style-{id}")),
                    label,
                )
                .selected(current == id)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::PickStyle(value.clone()));
                    },
                )),
            );
        }
        control
    }

    pub(super) fn scope_control(
        &self,
        cx: &Context<'_, Self>,
    ) -> SegmentedControl {
        let library = self.snapshot.library;
        SegmentedControl::new("studio-scope", &self.theme)
            .option(
                SegmentedOption::new(
                    "studio-scope-episodes",
                    self.labels.episodes.clone(),
                )
                .selected(!library)
                .on_click(cx.listener(
                    |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ShowLibrary(false));
                    },
                )),
            )
            .option(
                SegmentedOption::new(
                    "studio-scope-library",
                    self.labels.library.clone(),
                )
                .selected(library)
                .on_click(cx.listener(
                    |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ShowLibrary(true));
                    },
                )),
            )
    }

    pub(super) fn cached(&self, rel: &str) -> Option<Arc<RenderImage>> {
        self.images.get(rel).map(|cached| Arc::clone(&cached.image))
    }

    pub(super) fn style_label(&self, id: &str) -> String {
        match id {
            "daylight" => self.labels.style_daylight.to_string(),
            "night" => self.labels.style_night.to_string(),
            "ink" | "" => self.labels.style_ink.to_string(),
            other => other.to_string(),
        }
    }

    pub(super) fn kind_label(&self, id: &str) -> String {
        match id {
            "character" => self.labels.kind_character.to_string(),
            "scene" => self.labels.kind_scene.to_string(),
            "prop" => self.labels.kind_prop.to_string(),
            "other" => self.labels.kind_other.to_string(),
            other => other.to_string(),
        }
    }

    pub(super) fn status_label(&self, status: &str) -> String {
        match status {
            "active" => self.labels.status_active.to_string(),
            "completed" => self.labels.status_completed.to_string(),
            "draft" | "" => self.labels.status_draft.to_string(),
            other => other.to_string(),
        }
    }

    pub(super) fn status_tone(status: &str) -> PillTone {
        match status {
            "active" => PillTone::Active,
            "completed" => PillTone::Success,
            _ => PillTone::Neutral,
        }
    }

    pub(super) fn asset_state_view(
        &self,
        asset: &AssetCard,
    ) -> (String, PillTone) {
        if is_busy(&asset.state) {
            return (self.labels.state_drawing.to_string(), PillTone::Active);
        }
        match asset.state.as_ref() {
            "ready" | "completed" => {
                (self.labels.state_picture.to_string(), PillTone::Success)
            }
            "failed" => {
                (self.labels.fail_picture.to_string(), PillTone::Danger)
            }
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            _ => (self.labels.state_waiting.to_string(), PillTone::Neutral),
        }
    }

    pub(super) fn shot_state_view(
        &self,
        segment: &SegmentCard,
    ) -> (String, PillTone) {
        if is_busy(&segment.state) {
            return (self.labels.state_shooting.to_string(), PillTone::Active);
        }
        match segment.state.as_ref() {
            "ready" | "completed" => {
                (self.labels.state_ready.to_string(), PillTone::Success)
            }
            "failed" => (self.labels.fail_video.to_string(), PillTone::Danger),
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            _ => (self.labels.state_waiting.to_string(), PillTone::Neutral),
        }
    }

    pub(super) fn film_view(&self, status: &str) -> (String, PillTone) {
        match status {
            "running" => {
                (self.labels.state_running.to_string(), PillTone::Active)
            }
            "completed" => {
                (self.labels.state_clip.to_string(), PillTone::Success)
            }
            "failed" => (self.labels.fail_film.to_string(), PillTone::Danger),
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            other => (other.to_string(), PillTone::Neutral),
        }
    }

    pub(super) fn duration_label(&self, duration: &str) -> String {
        format!(
            "{} {duration} {}",
            self.labels.duration, self.labels.seconds
        )
    }

    pub(super) fn human_card_error(
        &self,
        error: &str,
        picture: bool,
    ) -> String {
        let trimmed = error.trim();
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("insufficient_credits")
            || trimmed.contains("积分不足")
        {
            return self.labels.credits_low.to_string();
        }
        if lower.contains("sensitive") {
            return self.labels.fault_sensitive.to_string();
        }
        match trimmed {
            "store" => self.labels.fault_store.to_string(),
            "json" => self.labels.fault_json.to_string(),
            "upload" => self.labels.fault_upload.to_string(),
            "export" => self.labels.fault_export.to_string(),
            "unknown"
            | "unknown_submit"
            | "submission_unknown"
            | "the submit response was not stored" => {
                self.labels.unknown_submit.to_string()
            }
            "auth" => self.labels.fault_auth.to_string(),
            "cancelled" => self.labels.fault_cancelled.to_string(),
            "download failed" | "download retrying" => {
                self.labels.fault_download.to_string()
            }
            _ if trimmed.is_empty() && picture => {
                self.labels.fail_picture.to_string()
            }
            _ if trimmed.is_empty() => self.labels.fail_video.to_string(),
            _ if trimmed.chars().count() > 96 => {
                let mut chars = trimmed.chars();
                let head: String = chars.by_ref().take(96).collect();
                format!("{head}…")
            }
            _ => trimmed.to_string(),
        }
    }

    pub(super) fn fold_open(&self, key: &str, default_open: bool) -> bool {
        if default_open {
            !self.closed_folds.contains(key)
        } else {
            self.open_folds.contains(key)
        }
    }

    pub(super) fn set_fold(
        &mut self,
        key: &str,
        open: bool,
        default_open: bool,
    ) {
        if default_open {
            if open {
                self.closed_folds.remove(key);
            } else {
                self.closed_folds.insert(key.to_string());
            }
        } else if open {
            self.open_folds.insert(key.to_string());
        } else {
            self.open_folds.remove(key);
        }
    }

    pub(super) fn fold_section(
        &self,
        key: String,
        title: SharedString,
        body: SharedString,
        default_open: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        if body.trim().is_empty() {
            return v_flex();
        }
        let expanded = self.fold_open(&key, default_open);
        let toggle = key.clone();
        let mut text = Text::new(TextRole::Caption, body)
            .id(SharedString::from(format!("fold-body-{key}")))
            .theme(self.theme);
        let mut block = div().w_full();
        if expanded {
            text = text.whitespace_normal();
            block = block
                .px(px(12.))
                .py(px(8.))
                .rounded(self.theme.radius_card())
                .bg(self.theme.soft());
        } else {
            text = text.truncate();
            block = block.overflow_hidden().whitespace_nowrap();
        }
        v_flex()
            .w_full()
            .gap(px(6.))
            .child(disclosure(
                SharedString::from(format!("fold-{key}")),
                title,
                expanded,
                &self.theme,
                cx.listener(move |this, open: &bool, _, cx| {
                    this.set_fold(&toggle, *open, default_open);
                    cx.notify();
                }),
            ))
            .child(block.child(text))
    }

    pub(super) fn fail_block(
        &self,
        key: String,
        human: String,
        technical: SharedString,
        cx: &Context<'_, Self>,
    ) -> Div {
        v_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .overflow_hidden()
            .gap(px(6.))
            .child(self.pill(human, PillTone::Danger))
            .child(self.fold_section(
                key,
                self.labels.state_failed.clone(),
                technical,
                false,
                cx,
            ))
    }

    pub(super) fn preview_modal(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let rel = self.preview_rel.as_deref()?;
        let image = self.cached(rel)?;
        let (width, height) = fit_media_box(&image, 640., 400.);
        Some(
            ModalShell::new(
                "studio-preview",
                self.labels.close_preview.clone(),
            )
            .title(self.labels.picture_kind.clone())
            .size(ModalSize::Large)
            .body_max_height(px(520.))
            .close_button(
                self.labels.close_preview.clone(),
                cx.listener(|this, _, _, cx| {
                    this.preview_rel = None;
                    cx.notify();
                }),
            )
            .body(
                div()
                    .w_full()
                    .max_w_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w(px(width))
                            .h(px(height))
                            .max_w_full()
                            .max_h(px(400.))
                            .overflow_hidden()
                            .rounded(self.theme.radius_card())
                            .bg(self.theme.soft())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(fitted_image(
                                image,
                                width,
                                height,
                                gpui::ObjectFit::Contain,
                            )),
                    ),
            )
            .render(&self.theme, &self.ui, cx),
        )
    }

    pub(super) fn player_modal(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let player = self.player.as_ref()?;
        if player.inline {
            return None;
        }
        let frame = player.decoded.get(&player.index).cloned().or_else(|| {
            self.snapshot
                .segments
                .iter()
                .find_map(|segment| {
                    primary_take(segment).and_then(|take| {
                        (take.media_rel == player.rel)
                            .then(|| {
                                take.poster_rel
                                    .as_deref()
                                    .and_then(|rel| self.cached(rel))
                            })
                            .flatten()
                    })
                })
                .or_else(|| {
                    self.snapshot.films.iter().find_map(|film| {
                        (film.rel.as_ref() == player.rel)
                            .then(|| {
                                film.poster_rel
                                    .as_deref()
                                    .and_then(|rel| self.cached(rel))
                            })
                            .flatten()
                    })
                })
                .or_else(|| {
                    self.snapshot.episodes.iter().find_map(|episode| {
                        (episode.video_rel.as_deref()
                            == Some(player.rel.as_str()))
                        .then(|| self.cached(&episode.poster))
                        .flatten()
                    })
                })
        });
        let mut body = v_flex()
            .w_full()
            .max_w_full()
            .gap(px(12.))
            .items_center()
            .overflow_hidden();
        if let Some(image) = frame {
            let (width, height) = fit_media_box(&image, 640., 400.);
            body = body.child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .max_w(px(width))
                    .max_h(px(height))
                    .flex_none()
                    .overflow_hidden()
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(fitted_image(
                        image,
                        width,
                        height,
                        gpui::ObjectFit::Contain,
                    )),
            );
        }
        if player.loading {
            body = body.child(loading_status(
                "studio-player-loading",
                self.labels.player_loading.clone(),
                &self.theme,
            ));
        } else if player.failed {
            body = body.child(
                Text::new(TextRole::Body, self.labels.player_failed.clone())
                    .id("studio-player-failed")
                    .theme(self.theme),
            );
        }
        let mut modal =
            ModalShell::new("studio-player", self.labels.close_preview.clone())
                .title(self.labels.preview_video.clone())
                .size(ModalSize::Large)
                .body_max_height(px(520.))
                .close_button(
                    self.labels.close_preview.clone(),
                    cx.listener(|this, _, _, cx| {
                        this.player = None;
                        cx.notify();
                    }),
                )
                .body(body);
        if !player.loading && !player.failed {
            let label = if player.playing {
                self.labels.pause.clone()
            } else {
                self.labels.play.clone()
            };
            modal = modal.footer(
                Button::new("studio-player-toggle", label)
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        if let Some(player) = this.player.as_mut() {
                            player.playing = !player.playing;
                        }
                        cx.notify();
                    })),
            );
        }
        Some(modal.render(&self.theme, &self.ui, cx))
    }

    pub(super) fn stage_copy(&self, stage: &str) -> String {
        match stage {
            "submitting" => self.labels.stage_submit.to_string(),
            "polling" | "running" => self.labels.stage_poll.to_string(),
            "downloading" => self.labels.stage_download.to_string(),
            "saving" => self.labels.stage_save.to_string(),
            "ready" | "completed" => self.labels.state_ready.to_string(),
            "failed" => self.labels.state_failed.to_string(),
            "queued" => self.labels.batch_done.to_string(),
            "waiting" => self.labels.state_waiting.to_string(),
            other => other.to_string(),
        }
    }
}

pub(super) fn pane_row() -> Div {
    div()
        .flex()
        .flex_row()
        .items_stretch()
        .w_full()
        .min_w_0()
        .overflow_hidden()
}

/// Paint a decoded still into a definite box.
///
/// `gpui::img` writes the bitmap's intrinsic size into layout, so a landscape
/// still grows past its tile and covers the next pane. Canvas keeps the
/// layout box fixed and lets object-fit letterbox or crop inside it.
pub(super) fn fitted_image(
    image: Arc<RenderImage>,
    width: f32,
    height: f32,
    fit: gpui::ObjectFit,
) -> gpui::AnyElement {
    let width = width.max(1.);
    let height = height.max(1.);
    gpui::canvas(
        move |_, _, _| image,
        move |bounds, image, window, _| {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                return;
            }
            let image_bounds = fit.get_bounds(bounds, image.size(0));
            let _ = window.paint_image(
                bounds,
                image_bounds,
                gpui::Corners::default(),
                image,
                0,
                false,
            );
        },
    )
    .w(px(width))
    .h(px(height))
    .min_w(px(width))
    .max_w(px(width))
    .min_h(px(height))
    .max_h(px(height))
    .flex_none()
    .overflow_hidden()
    .into_any_element()
}

pub(super) const RAIL_WIDTH: f32 = 256.;
pub(super) const RAIL_THUMB_W: f32 = 230.;
pub(super) const RAIL_THUMB_H: f32 = 130.;

pub(super) fn episode_poster_box(aspect: &str) -> (f32, f32) {
    match aspect {
        "16:9" => (240., 135.),
        "1:1" => (180., 180.),
        _ => (148., 220.),
    }
}

pub(super) fn chip_grid(chips: [gpui::AnyElement; 4]) -> Div {
    let mut row = h_flex()
        .w_full()
        .min_w_0()
        .gap(px(6.))
        .flex_wrap()
        .items_center()
        .overflow_hidden();
    for chip in chips {
        row = row.child(chip);
    }
    row
}

pub(super) fn portrait_box(aspect: &str, height: f32) -> (f32, f32) {
    let width = match aspect {
        "16:9" => height * 16.0 / 9.0,
        "1:1" => height,
        _ => height * 9.0 / 16.0,
    };
    (width, height)
}

pub(super) fn stage_preview_limits(
    viewport_w: f32,
    viewport_h: f32,
    inspector_open: bool,
    narrow: bool,
) -> (f32, f32) {
    let inspector = if inspector_open {
        if narrow { 280. } else { 340. }
    } else {
        0.
    };
    let width = (viewport_w - RAIL_WIDTH - inspector - 96.).max(280.);
    let height = (viewport_h - 220.).max(240.);
    (width * 0.78, height * 0.72)
}

pub(super) fn fit_media_box(
    image: &RenderImage,
    max_w: f32,
    max_h: f32,
) -> (f32, f32) {
    let size = image.size(0);
    let width = u32::from(size.width) as f32;
    let height = u32::from(size.height) as f32;
    if width <= 0. || height <= 0. {
        return (max_w, max_h);
    }
    let scale = (max_w / width).min(max_h / height);
    ((width * scale).round(), (height * scale).round())
}
