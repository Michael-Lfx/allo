//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, EmptyState, Text, TextRole, Title, TitleLevel,
    filter_chip, h_divider, scroll_area,
};
use gpui::{
    ClickEvent, Context, Div, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};

use super::StudioDesk;
use crate::model::{StudioAction, StudioStep};

impl StudioDesk {
    pub(super) fn episode(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let narrow = window.viewport_size().width < px(1100.);
        let show_inspector = self.inspector_open;
        let mut workspace = super::chrome::pane_row()
            .flex_1()
            .min_h(px(0.))
            .min_w_0()
            .overflow_hidden();
        if !(narrow && show_inspector) {
            workspace = workspace.child(self.episode_rail(cx));
        }
        workspace = workspace.child(
            scroll_area("studio-episode-stage", &self.theme)
                .flex_1()
                .h_full()
                .min_w_0()
                .min_h(px(0.))
                .overflow_hidden()
                .viewport_style(|view| {
                    view.w_full().flex().flex_col().items_stretch()
                })
                .child(self.episode_stage(window, cx)),
        );
        if show_inspector {
            workspace = workspace.child(self.episode_inspector(narrow, cx));
        }
        let mut column = v_flex()
            .size_full()
            .child(self.episode_header(narrow, cx))
            .child(h_divider().theme(self.theme));
        if let Some(notice) = self.notice_banner() {
            column = column.child(
                div()
                    .w_full()
                    .px(flowy_ui::PAGE_INSET)
                    .pt(px(12.))
                    .child(notice),
            );
        }
        column.child(workspace).into_any_element()
    }

    pub(super) fn episode_header(
        &self,
        narrow: bool,
        cx: &Context<'_, Self>,
    ) -> Div {
        let _ = narrow;
        let title = if self.snapshot.episode_title.is_empty() {
            self.snapshot.title.clone()
        } else {
            format!("{} / {}", self.snapshot.title, self.snapshot.episode_title)
                .into()
        };
        v_flex()
            .w_full()
            .flex_none()
            .overflow_hidden()
            .px(flowy_ui::PAGE_INSET)
            .pt(px(16.))
            .pb(px(12.))
            .gap(px(12.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(self.back_button(cx))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(2.))
                            .child(
                                Title::new(TitleLevel::Section, title)
                                    .id("studio-episode-title")
                                    .truncate()
                                    .theme(self.theme),
                            )
                            .child(
                                Text::new(
                                    TextRole::Caption,
                                    self.episode_meta(),
                                )
                                .id("studio-episode-meta")
                                .theme(self.theme)
                                .truncate(),
                            ),
                    )
                    .child(
                        div().flex_none().child(self.project_talk_button(cx)),
                    )
                    .child(
                        div().flex_none().child(
                            Button::new(
                                "studio-inspector-toggle",
                                if self.inspector_open {
                                    self.labels.hide_inspector.clone()
                                } else {
                                    self.labels.inspector.clone()
                                },
                            )
                            .ghost()
                            .size(ControlSize::Small)
                            .theme(self.theme)
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, _, cx| {
                                    this.inspector_open = !this.inspector_open;
                                    cx.notify();
                                },
                            )),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .flex_wrap()
                    .overflow_hidden()
                    .child(self.step_bar(cx))
                    .child(
                        div()
                            .flex_none()
                            .max_w(px(280.))
                            .overflow_hidden()
                            .child(self.model_bar(cx)),
                    ),
            )
    }

    fn step_bar(&self, cx: &Context<'_, Self>) -> Div {
        let steps = [
            (
                StudioStep::Script,
                "studio-step-script",
                self.labels.script.clone(),
            ),
            (
                StudioStep::Assets,
                "studio-step-assets",
                self.labels.assets.clone(),
            ),
            (
                StudioStep::Video,
                "studio-step-video",
                self.labels.video.clone(),
            ),
            (
                StudioStep::Export,
                "studio-step-export",
                self.labels.export_step.clone(),
            ),
        ];
        let mut row = h_flex().min_w_0().gap(px(8.)).flex_wrap();
        for (step, id, label) in steps {
            let current = self.snapshot.step == step;
            row = row.child(
                filter_chip(id, label, current, &self.theme).on_click(
                    cx.listener(move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::SelectStep(step));
                    }),
                ),
            );
        }
        row
    }

    fn episode_rail(&self, cx: &Context<'_, Self>) -> Div {
        let body = match self.snapshot.step {
            StudioStep::Script => self.script_rail(cx),
            StudioStep::Assets => self.asset_rail(cx),
            StudioStep::Video => {
                let selected = self.selected_segment.clone().or_else(|| {
                    self.snapshot
                        .segments
                        .first()
                        .map(|segment| segment.id.to_string())
                });
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(self.shot_filters(cx))
                    .child(self.shot_list(
                        &self.snapshot.segments,
                        selected.as_deref(),
                        cx,
                    ))
                    .into_any_element()
            }
            StudioStep::Export => self.export_rail(cx),
        };
        v_flex()
            .w(px(super::chrome::RAIL_WIDTH))
            .max_w(px(super::chrome::RAIL_WIDTH))
            .min_w(px(super::chrome::RAIL_WIDTH))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .min_w_0()
            .overflow_hidden()
            .border_r_1()
            .border_color(self.theme.hairline())
            .child(
                scroll_area("studio-episode-rail", &self.theme)
                    .flex_1()
                    .h_full()
                    .w_full()
                    .min_w_0()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .p(px(12.))
                    .viewport_style(|view| {
                        view.w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .flex_col()
                            .items_stretch()
                    })
                    .child(body),
            )
    }

    fn script_rail(&self, _cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                Text::new(TextRole::Caption, self.labels.script.clone())
                    .id("studio-script-rail")
                    .theme(self.theme),
            )
            .into_any_element()
    }

    fn asset_rail(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut list = v_flex().w_full().gap(px(8.));
        list = list.child(self.asset_add_row(cx));
        list = list.child(self.asset_filters(cx));
        for asset in &self.snapshot.assets {
            if self.asset_filter.as_ref() != "all"
                && asset.kind.as_ref() != self.asset_filter.as_ref()
            {
                continue;
            }
            list = list.child(self.asset_rail_tile(asset, cx));
        }
        list.into_any_element()
    }

    fn asset_rail_tile(
        &self,
        asset: &crate::model::AssetCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = asset.id.to_string();
        let pick = id.clone();
        let selected = self.selected_asset.as_deref()
            == Some(asset.id.as_ref())
            || (self.selected_asset.is_none()
                && self.snapshot.assets.first().map(|first| first.id.as_ref())
                    == Some(asset.id.as_ref()));
        let key = asset.image_rel.clone().unwrap_or_default();
        flowy_ui::interactive(
            SharedString::from(format!("asset-rail-{id}")),
            asset.name.clone(),
            &self.theme,
        )
        .w_full()
        .max_w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(8.))
        .overflow_hidden()
        .cursor_pointer()
        .child(self.media_frame_fit(
            &key,
            &self.kind_label(&asset.kind),
            super::chrome::RAIL_THUMB_W,
            super::chrome::RAIL_THUMB_H,
            gpui::ObjectFit::Contain,
        ))
        .child(
            Text::new(TextRole::Body, asset.name.clone())
                .id(SharedString::from(format!("asset-rail-name-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .when(selected, |tile| {
            tile.border_1().border_color(self.theme.ink())
        })
        .on_click(cx.listener(
            move |this, _: &ClickEvent, window, cx| {
                this.selected_asset = Some(pick.clone());
                this.selected_styling = None;
                this.note_asset = None;
                this.picture_asset = None;
                this.sync_asset_fields(window, cx);
                cx.notify();
            },
        ))
    }

    fn export_rail(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        self.export_picks(cx).into_any_element()
    }

    fn episode_stage(&self, window: &Window, cx: &Context<'_, Self>) -> Div {
        let mut body = v_flex()
            .w_full()
            .min_w_0()
            .items_stretch()
            .p(px(16.))
            .gap(px(16.));
        if self.snapshot.step == StudioStep::Assets {
            body = body.h_full();
        }
        if let Some(primary) = self.step_primary(cx) {
            body = body.child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .gap(px(8.))
                    .overflow_hidden()
                    .child(primary),
            );
        }
        body = body.child(match self.snapshot.step {
            StudioStep::Script => self.script_stage(cx),
            StudioStep::Assets => self.asset_stage(window, cx),
            StudioStep::Video => self.video_stage(window, cx),
            StudioStep::Export => self.export_stage(cx),
        });
        body
    }

    fn step_primary(&self, cx: &Context<'_, Self>) -> Option<gpui::AnyElement> {
        match self.snapshot.step {
            StudioStep::Script => Some(
                self.action_button(
                    "studio-save",
                    self.labels.save_continue.clone(),
                    true,
                    cx,
                    StudioAction::SaveScript,
                )
                .into_any_element(),
            ),
            StudioStep::Assets => self.asset_primary(cx),
            StudioStep::Video => self.video_primary(cx),
            StudioStep::Export => Some(
                self.action_button(
                    "studio-export",
                    self.labels.export_run.clone(),
                    true,
                    cx,
                    StudioAction::Export,
                )
                .into_any_element(),
            ),
        }
    }

    fn asset_primary(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if self.snapshot.script.trim().is_empty() {
            return Some(self.step_block(
                "studio-assets-block",
                self.labels.script_first.clone(),
                self.labels.goto_script.clone(),
                StudioStep::Script,
                cx,
            ));
        }
        if self.snapshot.assets.is_empty() {
            return Some(
                self.action_button(
                    "studio-extract",
                    self.labels.extract_all.clone(),
                    true,
                    cx,
                    StudioAction::Extract,
                )
                .into_any_element(),
            );
        }
        if self.missing_asset_count() > 0 {
            return Some(self.asset_fill_button(cx));
        }
        None
    }

    fn video_primary(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if self.snapshot.script.trim().is_empty() {
            return Some(self.step_block(
                "studio-video-block",
                self.labels.script_first.clone(),
                self.labels.goto_script.clone(),
                StudioStep::Script,
                cx,
            ));
        }
        if self.snapshot.segments.is_empty() {
            return Some(
                self.action_button(
                    "studio-break",
                    self.labels.split.clone(),
                    true,
                    cx,
                    StudioAction::BreakStoryboard,
                )
                .into_any_element(),
            );
        }
        let ready = self
            .snapshot
            .segments
            .iter()
            .all(|segment| !segment.takes.is_empty());
        if ready {
            return None;
        }
        let id = self
            .selected_segment
            .clone()
            .or_else(|| {
                self.snapshot
                    .segments
                    .first()
                    .map(|segment| segment.id.to_string())
            })
            .unwrap_or_default();
        let failed = self.snapshot.segments.iter().any(|segment| {
            segment.id.as_ref() == id && segment.state.as_ref() == "failed"
        });
        if failed {
            return Some(
                self.action_button(
                    "studio-retry-shot",
                    self.labels.retry_shot.clone(),
                    true,
                    cx,
                    StudioAction::RetryShot(id),
                )
                .into_any_element(),
            );
        }
        Some(
            self.action_button(
                "studio-generate-shot",
                self.labels.generate_video.clone(),
                true,
                cx,
                StudioAction::GenerateVideo(id),
            )
            .into_any_element(),
        )
    }

    fn script_stage(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        self.script_step(cx)
    }

    fn asset_stage(
        &self,
        window: &Window,
        _cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.snapshot.assets.is_empty() {
            return v_flex()
                .w_full()
                .min_w_0()
                .gap(px(16.))
                .child(
                    EmptyState::new(
                        self.labels.assets.clone(),
                        self.labels.guide_assets.clone(),
                    )
                    .theme(self.theme),
                )
                .into_any_element();
        }
        let selected = self
            .selected_asset
            .as_deref()
            .and_then(|id| {
                self.snapshot
                    .assets
                    .iter()
                    .find(|asset| asset.id.as_ref() == id)
            })
            .or_else(|| self.snapshot.assets.first());
        let Some(asset) = selected else {
            return div().into_any_element();
        };
        let key = asset.image_rel.clone().unwrap_or_default();
        let viewport = window.viewport_size();
        let narrow = viewport.width < px(1100.);
        let (max_w, max_h) = super::chrome::stage_preview_limits(
            viewport.width.as_f32(),
            viewport.height.as_f32(),
            self.inspector_open,
            narrow,
        );
        let (preview_w, preview_h) = self.cached(&key).map_or_else(
            || (max_w.min(520.), max_h.min(420.)),
            |image| super::chrome::fit_media_box(&image, max_w, max_h),
        );
        v_flex()
            .w_full()
            .min_w_0()
            .flex_1()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .gap(px(12.))
            .child(self.media_frame_fit(
                &key,
                &asset.name,
                preview_w,
                preview_h,
                gpui::ObjectFit::Contain,
            ))
            .child(
                Title::new(TitleLevel::Section, asset.name.clone())
                    .id("studio-asset-stage-title")
                    .theme(self.theme),
            )
            .into_any_element()
    }

    fn video_stage(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.snapshot.segments.is_empty() {
            return EmptyState::new(
                self.labels.video.clone(),
                self.labels.guide_video.clone(),
            )
            .theme(self.theme)
            .into_any_element();
        }
        let selected = self
            .selected_segment
            .as_deref()
            .and_then(|id| {
                self.snapshot
                    .segments
                    .iter()
                    .find(|segment| segment.id.as_ref() == id)
            })
            .or_else(|| self.snapshot.segments.first())
            .cloned();
        v_flex()
            .w_full()
            .min_w_0()
            .flex_1()
            .items_stretch()
            .overflow_hidden()
            .gap(px(16.))
            .child(self.video_retry_bar(&self.snapshot.segments, cx))
            .child(self.shot_monitor(selected.as_ref(), window, cx))
            .into_any_element()
    }

    fn export_stage(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        self.export_step(cx)
    }

    fn episode_inspector(&self, narrow: bool, cx: &Context<'_, Self>) -> Div {
        let body = match self.snapshot.step {
            StudioStep::Script => self.script_inspector(cx),
            StudioStep::Assets => self.asset_inspector_pane(cx),
            StudioStep::Video => {
                let selected = self
                    .selected_segment
                    .as_deref()
                    .and_then(|id| {
                        self.snapshot
                            .segments
                            .iter()
                            .find(|segment| segment.id.as_ref() == id)
                    })
                    .or_else(|| self.snapshot.segments.first())
                    .cloned();
                v_flex()
                    .w_full()
                    .min_w_0()
                    .gap(px(12.))
                    .child(self.shot_script(selected.as_ref(), cx))
                    .child(self.video_batch_fold(cx))
                    .into_any_element()
            }
            StudioStep::Export => self.export_inspector(cx),
        };
        v_flex()
            .w(px(if narrow { 280. } else { 340. }))
            .max_w(px(if narrow { 280. } else { 340. }))
            .min_w(px(if narrow { 280. } else { 340. }))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .overflow_hidden()
            .border_l_1()
            .border_color(self.theme.hairline())
            .child(
                scroll_area("studio-episode-inspector", &self.theme)
                    .flex_1()
                    .h_full()
                    .w_full()
                    .min_w_0()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .p(px(12.))
                    .viewport_style(|view| {
                        view.w_full()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .items_stretch()
                    })
                    .child(body),
            )
    }

    fn script_inspector(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .w_full()
            .min_w_0()
            .gap(px(8.))
            .child(self.desk_fold(
                "script-rewrite".into(),
                self.labels.rewrite.clone(),
                v_flex().w_full().child(self.action_button(
                    "studio-rewrite",
                    self.labels.rewrite.clone(),
                    false,
                    cx,
                    StudioAction::Rewrite,
                )),
                cx,
            ))
            .child(
                self.desk_fold(
                    "script-snapshots".into(),
                    self.labels.snapshots.clone(),
                    v_flex()
                        .w_full()
                        .gap(px(8.))
                        .child(self.snapshot_toggle("script", cx)),
                    cx,
                ),
            )
            .into_any_element()
    }

    fn asset_inspector_pane(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let selected = self
            .selected_asset
            .as_deref()
            .and_then(|id| {
                self.snapshot
                    .assets
                    .iter()
                    .find(|asset| asset.id.as_ref() == id)
            })
            .or_else(|| self.snapshot.assets.first());
        selected.map_or_else(
            || div().into_any_element(),
            |asset| self.asset_inspector(asset, cx).into_any_element(),
        )
    }

    fn export_inspector(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                filter_chip(
                    "studio-burn",
                    self.labels.burn_subtitles.clone(),
                    self.snapshot.burn,
                    &self.theme,
                )
                .on_click(cx.listener(
                    |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::ToggleBurn);
                    },
                )),
            )
            .child(
                self.desk_fold(
                    "export-sidecars".into(),
                    self.labels.export_srt.clone(),
                    v_flex()
                        .w_full()
                        .gap(px(8.))
                        .child(self.action_button(
                            "studio-export-srt",
                            self.labels.export_srt.clone(),
                            false,
                            cx,
                            StudioAction::ExportSidecar("srt".into()),
                        ))
                        .child(self.action_button(
                            "studio-export-ass",
                            self.labels.export_ass.clone(),
                            false,
                            cx,
                            StudioAction::ExportSidecar("ass".into()),
                        ))
                        .child(self.action_button(
                            "studio-export-jianying",
                            self.labels.export_jianying.clone(),
                            false,
                            cx,
                            StudioAction::ExportSidecar("jianying".into()),
                        )),
                    cx,
                ),
            )
            .child(self.desk_fold(
                "export-status".into(),
                if self.snapshot.status.as_ref() == "completed" {
                    self.labels.mark_active.clone()
                } else {
                    self.labels.mark_complete.clone()
                },
                v_flex().w_full().child(self.action_button(
                    "studio-mark-complete",
                    if self.snapshot.status.as_ref() == "completed" {
                        self.labels.mark_active.clone()
                    } else {
                        self.labels.mark_complete.clone()
                    },
                    false,
                    cx,
                    StudioAction::MarkComplete,
                )),
                cx,
            ))
            .into_any_element()
    }

    pub(super) fn back_button(&self, cx: &Context<'_, Self>) -> Button {
        self.action_button(
            "studio-back",
            self.labels.back.clone(),
            false,
            cx,
            StudioAction::Back,
        )
        .ghost()
        .size(ControlSize::Small)
    }

    pub(super) fn step_block(
        &self,
        id: &'static str,
        body: SharedString,
        action: SharedString,
        step: StudioStep,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        v_flex()
            .w_full()
            .gap(px(16.))
            .child(
                EmptyState::new(self.labels.not_ready.clone(), body)
                    .theme(self.theme),
            )
            .child(self.action_button(
                id,
                action,
                true,
                cx,
                StudioAction::SelectStep(step),
            ))
            .into_any_element()
    }

    pub(super) fn episode_meta(&self) -> String {
        format!(
            "{} · {} · {}",
            self.snapshot.aspect,
            self.style_label(&self.snapshot.style),
            self.account_line()
        )
    }

    pub(super) fn account_line(&self) -> String {
        if !self.snapshot.account.signed_in {
            return self.labels.sign_in.to_string();
        }
        let balance = self
            .snapshot
            .account
            .balance
            .map_or_else(|| "-".to_string(), |value| value.to_string());
        format!("{} {balance}", self.labels.balance)
    }
}
