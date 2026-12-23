//! Studio view pieces. [`super::StudioDesk`] keeps state and events.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, EmptyState, Title, TitleLevel, h_divider, scroll_area,
};
use gpui::{
    ClickEvent, Context, Div, InteractiveElement, IntoElement, ParentElement,
    SharedString, StatefulInteractiveElement, Styled, div, px,
};

use super::{StudioDesk, readable_detail};
use crate::model::{AssetCard, EpisodeCard, StudioAction};

impl StudioDesk {
    pub(super) fn project(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .size_full()
            .child(self.project_header(cx))
            .child(h_divider().theme(self.theme))
            .child({
                let mut workspace = super::chrome::pane_row()
                    .flex_1()
                    .min_h(px(0.))
                    .min_w_0()
                    .w_full()
                    .overflow_hidden();
                workspace = workspace.child(
                    scroll_area("studio-project", &self.theme)
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .min_h(px(0.))
                        .overflow_hidden()
                        .viewport_style(|view| {
                            view.w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .items_stretch()
                        })
                        .child(self.project_body(cx)),
                );
                if self.snapshot.library
                    && let Some(asset) = self.library_selected_asset()
                {
                    workspace =
                        workspace.child(self.library_inspector_pane(asset, cx));
                }
                workspace
            })
            .into_any_element()
    }

    fn project_header(&self, cx: &Context<'_, Self>) -> Div {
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
                                Title::new(
                                    TitleLevel::Section,
                                    self.snapshot.title.clone(),
                                )
                                .id("studio-project-title")
                                .truncate()
                                .theme(self.theme),
                            )
                            .child(
                                flowy_ui::Text::new(
                                    flowy_ui::TextRole::Caption,
                                    format!(
                                        "{} · {}",
                                        self.snapshot.aspect,
                                        self.style_label(&self.snapshot.style)
                                    ),
                                )
                                .id("studio-project-meta")
                                .theme(self.theme),
                            ),
                    )
                    .child(self.project_talk_button(cx))
                    .child(self.project_delete_button(cx)),
            )
            .child(self.scope_control(cx))
    }

    pub(super) fn project_talk_button(&self, cx: &Context<'_, Self>) -> Button {
        let id = self.snapshot.opus_id.to_string();
        Button::new("studio-project-talk", self.labels.talk.clone())
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                cx.emit(StudioAction::Talk(id.clone()));
            }))
    }

    fn project_delete_button(&self, cx: &Context<'_, Self>) -> Button {
        let id = self.snapshot.opus_id.to_string();
        Button::new("studio-project-delete", self.labels.delete_project.clone())
            .ghost()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                cx.emit(StudioAction::DeleteProject(id.clone()));
            }))
    }

    fn project_body(&self, cx: &Context<'_, Self>) -> Div {
        let mut body = v_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .items_stretch()
            .overflow_hidden()
            .p(flowy_ui::PAGE_INSET)
            .gap(px(16.));
        if let Some(notice) = self.notice_banner() {
            body = body.child(notice);
        }
        if self.snapshot.library {
            body = body.child(self.library_body(cx));
        } else {
            body = body.child(self.project_episode_stage(cx));
        }
        body
    }

    fn project_episode_stage(
        &self,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        if self.snapshot.episodes.is_empty() {
            return v_flex()
                .w_full()
                .items_start()
                .py(px(24.))
                .gap(px(16.))
                .child(
                    EmptyState::new(
                        self.labels.episodes.clone(),
                        self.labels.guide_episodes.clone(),
                    )
                    .theme(self.theme),
                )
                .child(self.action_button(
                    "studio-new-episode-empty",
                    self.labels.new_episode.clone(),
                    true,
                    cx,
                    StudioAction::OpenEpisode(String::new()),
                ))
                .into_any_element();
        }
        let mut grid = h_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .flex_wrap()
            .items_start()
            .gap(px(16.));
        for episode in &self.snapshot.episodes {
            grid = grid.child(self.episode_list_card(episode, cx));
        }
        v_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .items_stretch()
            .overflow_hidden()
            .gap(px(16.))
            .child(
                h_flex()
                    .w_full()
                    .min_w_0()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .flex_wrap()
                    .child(
                        Title::new(
                            TitleLevel::Section,
                            self.labels.episodes.clone(),
                        )
                        .id("studio-episode-list-title")
                        .theme(self.theme),
                    )
                    .child(self.action_button(
                        "studio-new-episode",
                        self.labels.new_episode.clone(),
                        false,
                        cx,
                        StudioAction::OpenEpisode(String::new()),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(grid),
            )
            .into_any_element()
    }

    fn episode_list_card(
        &self,
        episode: &EpisodeCard,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let id = episode.id.to_string();
        let mut meta = episode.progress.to_string();
        if meta.is_empty() {
            meta = self.status_label(&episode.status);
        }
        let (poster_w, poster_h) = (196., 110.);
        let card_w = poster_w + 16.;
        let detail = readable_detail(&episode.detail).filter(|text| {
            text != episode.title.as_ref()
                && text != self.snapshot.title.as_ref()
        });
        v_flex()
            .w(px(card_w))
            .max_w(px(card_w))
            .min_w(px(card_w))
            .flex_none()
            .gap(px(8.))
            .p(px(8.))
            .overflow_hidden()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(
                self.episode_poster(
                    episode, "list", poster_w, poster_h, true, cx,
                ),
            )
            .child(
                flowy_ui::Text::new(
                    flowy_ui::TextRole::Body,
                    episode.title.clone(),
                )
                .id(SharedString::from(format!("episode-list-title-{id}")))
                .theme(self.theme)
                .truncate(),
            )
            .child(
                flowy_ui::Text::new(flowy_ui::TextRole::Caption, meta)
                    .id(SharedString::from(format!("episode-list-meta-{id}")))
                    .theme(self.theme)
                    .truncate(),
            )
            .child(
                flowy_ui::Text::new(
                    flowy_ui::TextRole::Caption,
                    detail.unwrap_or_default(),
                )
                .id(SharedString::from(format!("episode-list-detail-{id}")))
                .theme(self.theme)
                .truncate(),
            )
            .child(
                Button::new(
                    SharedString::from(format!("episode-open-{id}")),
                    self.labels.open.clone(),
                )
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::OpenEpisode(id.clone()));
                    },
                )),
            )
            .into_any_element()
    }

    fn library_body(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.assets.is_empty() {
            return v_flex()
                .w_full()
                .items_center()
                .py(px(24.))
                .child(
                    EmptyState::new(
                        self.labels.library.clone(),
                        self.labels.guide_assets.clone(),
                    )
                    .theme(self.theme),
                )
                .into_any_element();
        }
        let mut grid = h_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .flex_wrap()
            .items_start()
            .overflow_hidden()
            .gap(px(16.));
        for asset in &self.snapshot.assets {
            if self.asset_filter.as_ref() != "all"
                && asset.kind.as_ref() != self.asset_filter.as_ref()
            {
                continue;
            }
            grid = grid.child(
                div()
                    .w(px(168.))
                    .max_w(px(168.))
                    .min_w(px(168.))
                    .flex_none()
                    .overflow_hidden()
                    .child(self.asset_tile(asset, cx)),
            );
        }
        v_flex()
            .w_full()
            .max_w_full()
            .min_w_0()
            .items_stretch()
            .overflow_hidden()
            .gap(px(16.))
            .child(self.asset_fill_button(cx))
            .child(self.asset_filters(cx))
            .child(
                div()
                    .w_full()
                    .max_w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .child(grid),
            )
            .into_any_element()
    }

    fn library_selected_asset(&self) -> Option<&AssetCard> {
        self.selected_asset
            .as_deref()
            .and_then(|id| {
                self.snapshot
                    .assets
                    .iter()
                    .find(|asset| asset.id.as_ref() == id)
            })
            .or_else(|| self.snapshot.assets.first())
    }

    fn library_inspector_pane(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        v_flex()
            .w(px(280.))
            .max_w(px(280.))
            .min_w(px(280.))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .min_w_0()
            .overflow_hidden()
            .border_l_1()
            .border_color(self.theme.hairline())
            .child(
                scroll_area("studio-library-inspector", &self.theme)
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
                    .child(self.library_inspector(asset, cx)),
            )
    }

    fn episode_poster(
        &self,
        episode: &EpisodeCard,
        surface: &str,
        max_w: f32,
        max_h: f32,
        show_play: bool,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let frame = self.media_frame_fit(
            &episode.poster,
            &self.snapshot.aspect,
            max_w,
            max_h,
            gpui::ObjectFit::Cover,
        );
        let Some(rel) = episode.video_rel.clone() else {
            return v_flex()
                .w(px(max_w))
                .max_w(px(max_w))
                .flex_none()
                .overflow_hidden()
                .child(frame)
                .child(div().w_full().h(px(28.)))
                .into_any_element();
        };
        let id = format!("{surface}-{}", episode.id);
        let mut poster = v_flex()
            .w(px(max_w))
            .max_w(px(max_w))
            .overflow_hidden()
            .rounded(self.theme.radius_card())
            .child(frame);
        if show_play {
            poster = poster.child(
                h_flex()
                    .w_full()
                    .h(px(28.))
                    .items_center()
                    .justify_center()
                    .bg(self.theme.accent())
                    .child(
                        flowy_ui::Text::new(
                            flowy_ui::TextRole::Caption,
                            self.labels.play.clone(),
                        )
                        .id(SharedString::from(format!(
                            "episode-play-label-{id}"
                        )))
                        .theme(self.theme)
                        .text_color(self.theme.on_accent()),
                    ),
            );
        }
        flowy_ui::interactive(
            SharedString::from(format!("episode-poster-{id}")),
            self.labels.play.clone(),
            &self.theme,
        )
        .w(px(max_w))
        .max_w(px(max_w))
        .flex_none()
        .cursor_pointer()
        .overflow_hidden()
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::Play(rel.clone()));
        }))
        .child(poster)
        .into_any_element()
    }
}
