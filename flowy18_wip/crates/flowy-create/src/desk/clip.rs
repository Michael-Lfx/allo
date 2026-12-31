//! Instant-clip result page.

use flowy_ui::Button;
use flowy_ui::prelude::*;
use flowy_ui::{PageColumn, Text, TextRole, Title, TitleLevel, scroll_area};
use gpui::{
    Context, InteractiveElement, IntoElement, ParentElement, SharedString,
    Styled, div, prelude::FluentBuilder, px,
};

use super::{VideoDesk, fitted_image};
use crate::model::VideoAction;

impl VideoDesk {
    pub(super) fn render_clip(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let Some(clip) = &self.snapshot.clip else {
            return div()
                .child(self.labels.recent_empty.clone())
                .into_any_element();
        };
        let portrait = clip.aspect != "16:9";
        let (width, height) = if self.snapshot.player_fullscreen {
            if portrait { (405., 720.) } else { (720., 405.) }
        } else if portrait {
            (270., 480.)
        } else {
            (480., 270.)
        };
        let mut preview = div()
            .w(px(width))
            .h(px(height))
            .rounded(px(16.))
            .bg(self.theme.card())
            .overflow_hidden();
        if let Some(image) = self.images.get(&self.snapshot.player_frame) {
            preview = preview.child(fitted_image(image.clone(), width, height));
        } else {
            preview = preview.child(
                div()
                    .p(px(16.))
                    .text_color(self.theme.muted())
                    .child(self.clip_status_label(&clip.status)),
            );
        }
        let mut refs = h_flex().gap(px(8.));
        for (index, path) in clip.references.iter().enumerate() {
            if let Some(image) = self.images.get(path) {
                refs = refs.child(
                    div().id(("clip-ref", index)).child(fitted_image(
                        image.clone(),
                        56.,
                        56.,
                    )),
                );
            }
        }
        let elapsed = if clip.created_at > 0 {
            unix_now().saturating_sub(clip.created_at)
        } else {
            0
        };
        let page =
            PageColumn::new()
                .child(
                    Button::new("clip-back", self.labels.back.clone())
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(|_, _, _, cx| {
                            cx.emit(VideoAction::BackHome);
                        })),
                )
                .child(
                    Title::new(
                        TitleLevel::Page,
                        self.clip_status_label(&clip.status),
                    )
                    .theme(self.theme),
                )
                .child(v_flex().items_center().child(preview))
                .child(
                    Text::new(
                        TextRole::Meta,
                        SharedString::from(format!(
                            "{:.0}% · {}s / {}s · {}s",
                            clip.progress * 100.0,
                            self.snapshot.player_position_ms / 1000,
                            self.snapshot.player_duration_ms / 1000,
                            elapsed
                        )),
                    )
                    .theme(self.theme),
                )
                .child(
                    div()
                        .w(px(280.))
                        .h(px(6.))
                        .rounded(px(3.))
                        .bg(self.theme.soft())
                        .child(
                            div()
                                .h(px(6.))
                                .w(px(280. * clip.progress.clamp(0.0, 1.0)))
                                .rounded(px(3.))
                                .bg(self.theme.ink()),
                        ),
                )
                .child(self.clip_steps(&clip.status))
                .when(!self.snapshot.notice.is_empty(), |col| {
                    col.child(div().text_color(self.theme.ink()).child(
                        SharedString::from(self.snapshot.notice.clone()),
                    ))
                })
                .when(!clip.error.is_empty(), |col| {
                    col.child(div().text_color(self.theme.muted()).child(
                        SharedString::from(
                            if self.snapshot.notice.is_empty() {
                                clip.error.clone()
                            } else {
                                self.snapshot.notice.clone()
                            },
                        ),
                    ))
                })
                .when(self.snapshot.player_silent, |col| {
                    col.child(
                        div()
                            .text_color(self.theme.muted())
                            .child(self.labels.silent.clone()),
                    )
                })
                .child(self.player_controls(cx))
                .child(refs)
                .child(
                    h_flex()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "clip-folder",
                                self.labels.open_folder.clone(),
                            )
                            .theme(self.theme)
                            .on_click(cx.listener(
                                |_, _, _, cx| {
                                    cx.emit(VideoAction::OpenClipFolder);
                                },
                            )),
                        )
                        .child(
                            Button::new("clip-copy", self.labels.copy.clone())
                                .theme(self.theme)
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(VideoAction::CopyClipPrompt);
                                })),
                        )
                        .child(
                            Button::new(
                                "clip-regen",
                                self.labels.regenerate.clone(),
                            )
                            .primary()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                |_, _, _, cx| {
                                    cx.emit(VideoAction::RegenerateClip);
                                },
                            )),
                        )
                        .when(
                            clip.status == "queued"
                                || clip.status == "submitting"
                                || clip.status == "running",
                            |row| {
                                row.child(
                                    Button::new(
                                        "clip-cancel",
                                        self.labels.cancel.clone(),
                                    )
                                    .theme(self.theme)
                                    .on_click(cx.listener(|_, _, _, cx| {
                                        cx.emit(VideoAction::CancelClip);
                                    })),
                                )
                            },
                        ),
                )
                .child(
                    Text::new(
                        TextRole::Meta,
                        SharedString::from(format!(
                            "{} · {}s · {} · {} · {}",
                            clip.prompt,
                            clip.duration,
                            clip.aspect,
                            clip.resolution,
                            clip.model
                        )),
                    )
                    .theme(self.theme),
                );
        scroll_area("clip-page", &self.theme)
            .size_full()
            .child(page)
            .into_any_element()
    }

    fn clip_status_label(&self, status: &str) -> SharedString {
        match status {
            "queued" | "submitting" => self.labels.clip_queued.clone(),
            "running" => self.labels.clip_running.clone(),
            "failed" | "canceled" => self.labels.clip_failed.clone(),
            "succeeded" => self.labels.clip_succeeded.clone(),
            _ => SharedString::from(status.to_string()),
        }
    }

    fn clip_steps(&self, status: &str) -> impl IntoElement {
        h_flex()
            .gap(px(8.))
            .child(
                div()
                    .text_color(self.theme.muted())
                    .child(self.labels.clip_queued.clone()),
            )
            .child(
                div()
                    .text_color(
                        if status == "running" || status == "succeeded" {
                            self.theme.ink()
                        } else {
                            self.theme.muted()
                        },
                    )
                    .child(self.labels.clip_running.clone()),
            )
            .child(
                div()
                    .text_color(if status == "succeeded" {
                        self.theme.ink()
                    } else {
                        self.theme.muted()
                    })
                    .child(self.labels.clip_succeeded.clone()),
            )
    }

    pub(super) fn player_controls(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let duration = self.snapshot.player_duration_ms.max(1);
        h_flex()
            .gap(px(8.))
            .child(
                Button::new(
                    "clip-play",
                    if self.snapshot.player_playing {
                        self.labels.pause_play.clone()
                    } else {
                        self.labels.play.clone()
                    },
                )
                .theme(self.theme)
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(VideoAction::PlayPause);
                })),
            )
            .child(
                Button::new("clip-seek-back", self.labels.seek.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let next = this
                            .snapshot
                            .player_position_ms
                            .saturating_sub(5_000);
                        cx.emit(VideoAction::Seek(next));
                    })),
            )
            .child(
                Button::new("clip-seek-fwd", "+5s")
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(VideoAction::Seek(
                            this.snapshot
                                .player_position_ms
                                .saturating_add(5_000),
                        ));
                    })),
            )
            .child(
                Button::new("clip-seek-start", "0%")
                    .theme(self.theme)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(VideoAction::SeekRatio(0.0));
                    })),
            )
            .child(
                Button::new("clip-seek-mid", "50%")
                    .theme(self.theme)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(VideoAction::SeekRatio(0.5));
                    })),
            )
            .child(
                Button::new("clip-seek-end", "100%")
                    .theme(self.theme)
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(VideoAction::SeekRatio(1.0));
                    })),
            )
            .child(div().text_color(self.theme.muted()).child(
                SharedString::from(format!(
                    "{}%",
                    self.snapshot.player_position_ms.saturating_mul(100)
                        / duration
                )),
            ))
            .child(
                Button::new("clip-mute", self.labels.mute.clone())
                    .theme(self.theme)
                    .toggled(self.snapshot.player_muted)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ToggleMute);
                    })),
            )
            .child(
                Button::new("clip-vol-down", self.labels.volume.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(VideoAction::SetVolume(
                            (this.snapshot.player_volume - 0.1).max(0.0),
                        ));
                    })),
            )
            .child(Button::new("clip-vol-up", "+").theme(self.theme).on_click(
                cx.listener(|this, _, _, cx| {
                    cx.emit(VideoAction::SetVolume(
                        (this.snapshot.player_volume + 0.1).min(1.0),
                    ));
                }),
            ))
            .child(
                Button::new("clip-full", self.labels.fullscreen.clone())
                    .theme(self.theme)
                    .toggled(self.snapshot.player_fullscreen)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ToggleFullscreen);
                    })),
            )
    }
}

fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(0))
}
