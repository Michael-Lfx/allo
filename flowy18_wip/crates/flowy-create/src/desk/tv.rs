//! TV plaza grid, detail actions, and campaign body.

use flowy_ui::Button;
use flowy_ui::prelude::*;
use flowy_ui::{PageColumn, Text, TextRole, Title, TitleLevel, scroll_area};
use gpui::{
    Context, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, div, prelude::FluentBuilder, px,
};

use super::{VideoDesk, fitted_image};
use crate::model::{TvCard, VideoAction};

impl VideoDesk {
    pub(super) fn tv_grid(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut grid = div().flex().flex_row().flex_wrap().gap(px(12.));
        if self.snapshot.channel == crate::model::TvChannel::Campaign {
            let cards = if self.snapshot.campaign_list.is_empty() {
                &self.snapshot.campaigns
            } else {
                &self.snapshot.campaign_list
            };
            if cards.is_empty() {
                return self.empty_state(self.labels.tv_empty.clone());
            }
            for (index, card) in cards.iter().enumerate() {
                let id = card.id;
                let mut tile = self
                    .card(("camp-list", index), card.title.clone())
                    .w(px(240.))
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .overflow_hidden()
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(VideoAction::OpenCampaign(id));
                    }));
                if let Some(image) = self.images.get(&card.poster) {
                    tile = tile.child(
                        div()
                            .w(px(240.))
                            .h(px(112.))
                            .overflow_hidden()
                            .child(fitted_image(image.clone(), 240., 112.)),
                    );
                }
                tile = tile.child(
                    v_flex()
                        .p(px(12.))
                        .gap(px(4.))
                        .child(SharedString::from(card.title.clone()))
                        .child(
                            Text::new(
                                TextRole::Caption,
                                SharedString::from(format!(
                                    "{} – {}",
                                    card.start_at, card.end_at
                                )),
                            )
                            .theme(self.theme),
                        ),
                );
                grid = grid.child(tile);
            }
            return grid.into_any_element();
        }
        let mut shown = 0_usize;
        for (index, card) in self.snapshot.tv.iter().enumerate() {
            if card.workflow.to_ascii_lowercase().contains("canvas") {
                continue;
            }
            shown = shown.saturating_add(1);
            grid = grid.child(self.tv_tile(index, card, cx));
        }
        if shown == 0 && self.snapshot.tv_featured.is_empty() {
            return self.empty_state(self.labels.tv_empty.clone());
        }
        if !self.snapshot.tv_featured.is_empty()
            && self.snapshot.channel == crate::model::TvChannel::All
            && self.snapshot.tv_query.trim().is_empty()
        {
            let mut featured = div().flex().flex_col().gap(px(8.));
            featured = featured.child(
                div()
                    .text_color(self.theme.muted())
                    .child(self.labels.featured.clone()),
            );
            let mut row = div().flex().flex_row().flex_wrap().gap(px(12.));
            for (index, card) in self.snapshot.tv_featured.iter().enumerate() {
                row = row.child(self.tv_tile(index + 10_000, card, cx));
            }
            featured = featured.child(row);
            return v_flex()
                .gap(px(16.))
                .child(featured)
                .child(grid)
                .into_any_element();
        }
        grid.into_any_element()
    }

    fn tv_tile(
        &self,
        index: usize,
        card: &TvCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = card.id;
        let width = 220.;
        let height = 124.;
        let radius = self.theme.radius_card();
        let mut tile = self
            .card(("tv", index), card.title.clone())
            .w(px(width))
            .rounded(radius)
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .overflow_hidden()
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(VideoAction::OpenTv(id));
            }));
        if let Some(image) = self.images.get(&card.cover) {
            tile = tile.child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .rounded_t(radius)
                    .overflow_hidden()
                    .child(fitted_image(image.clone(), width, height)),
            );
        } else {
            tile = tile.child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .rounded_t(radius)
                    .bg(self.theme.soft()),
            );
        }
        tile.child(
            v_flex()
                .p(px(8.))
                .gap(px(4.))
                .child(
                    Text::new(
                        TextRole::Body,
                        SharedString::from(card.title.clone()),
                    )
                    .theme(self.theme)
                    .truncate(),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("tv-like-{id}")),
                        if card.liked {
                            self.labels.liked.clone()
                        } else {
                            self.labels.like.clone()
                        },
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::Like(id));
                        },
                    )),
                ),
        )
    }

    pub(super) fn tv_detail(
        &self,
        card: &TvCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = card.id;
        v_flex()
            .gap(px(8.))
            .p(px(12.))
            .rounded(self.theme.modal_radius())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(
                Title::new(
                    TitleLevel::Card,
                    SharedString::from(card.title.clone()),
                )
                .theme(self.theme),
            )
            .child(
                Text::new(
                    TextRole::Meta,
                    SharedString::from(format!(
                        "{} · {} · {}{}",
                        card.workflow,
                        card.author,
                        card.likes,
                        if card.liked { " · ♥" } else { "" }
                    )),
                )
                .theme(self.theme),
            )
            .when(!card.description.is_empty(), |col| {
                col.child(
                    Text::new(
                        TextRole::Body,
                        SharedString::from(card.description.clone()),
                    )
                    .theme(self.theme),
                )
            })
            .when(!self.snapshot.notice.is_empty(), |col| {
                col.child(
                    div().text_color(self.theme.ink()).child(
                        SharedString::from(self.snapshot.notice.clone()),
                    ),
                )
            })
            .child({
                let mut preview = div()
                    .w(px(240.))
                    .h(px(136.))
                    .rounded(px(12.))
                    .overflow_hidden()
                    .bg(self.theme.canvas());
                if let Some(image) =
                    self.images.get(&self.snapshot.player_frame)
                {
                    preview =
                        preview.child(fitted_image(image.clone(), 240., 136.));
                } else if let Some(image) = self.images.get(&card.cover) {
                    preview =
                        preview.child(fitted_image(image.clone(), 240., 136.));
                }
                preview
            })
            .child(self.player_controls(cx))
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new("tv-prev", self.labels.tv_prev.clone())
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::TvPrev);
                            })),
                    )
                    .child(
                        Button::new("tv-next", self.labels.tv_next.clone())
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::TvNext);
                            })),
                    )
                    .child(
                        Button::new("tv-like", self.labels.like.clone())
                            .theme(self.theme)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(VideoAction::Like(id));
                            })),
                    )
                    .child(
                        Button::new("tv-remix", self.labels.remix.clone())
                            .theme(self.theme)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.emit(VideoAction::Remix(id));
                            })),
                    )
                    .when(card.is_mine, |row| {
                        row.child(
                            Button::new(
                                "tv-delete",
                                self.labels.delete.clone(),
                            )
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(VideoAction::DeleteTv(id));
                                },
                            )),
                        )
                    })
                    .child(
                        Button::new("tv-close", self.labels.back.clone())
                            .theme(self.theme)
                            .on_click(cx.listener(|_, _, _, cx| {
                                cx.emit(VideoAction::CloseTv);
                            })),
                    ),
            )
    }

    pub(super) fn render_campaign(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut page = PageColumn::new()
            .child(
                Button::new("camp-back", self.labels.back.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::BackHome);
                    })),
            )
            .child(
                Title::new(
                    TitleLevel::Page,
                    SharedString::from(self.snapshot.campaign_title.clone()),
                )
                .theme(self.theme),
            )
            .when(!self.snapshot.campaign_cover.is_empty(), |page| {
                page.child(
                    div()
                        .w_full()
                        .h(px(180.))
                        .rounded(px(12.))
                        .overflow_hidden()
                        .when_some(
                            self.images.get(&self.snapshot.campaign_cover),
                            |cover, image| {
                                cover.child(fitted_image(
                                    image.clone(),
                                    860.,
                                    180.,
                                ))
                            },
                        ),
                )
            })
            .child(
                Text::new(
                    TextRole::Meta,
                    SharedString::from(format!(
                        "{} · {} · {}",
                        self.snapshot.campaign_phase,
                        self.labels.campaign_countdown,
                        self.snapshot.campaign_end
                    )),
                )
                .theme(self.theme),
            )
            .when(!self.snapshot.campaign_summary.is_empty(), |page| {
                page.child(
                    Text::new(
                        TextRole::Body,
                        SharedString::from(
                            self.snapshot.campaign_summary.clone(),
                        ),
                    )
                    .theme(self.theme),
                )
            })
            .child(self.campaign_body(cx))
            .child(
                div()
                    .text_color(self.theme.muted())
                    .child(self.labels.campaign_winners.clone()),
            );
        page = page.child(self.tv_cards(&self.snapshot.campaign_winners, cx));
        page = page.child(
            div()
                .text_color(self.theme.muted())
                .child(self.labels.campaign_entries.clone()),
        );
        page = page.child(self.tv_cards(&self.snapshot.campaign_entries, cx));
        let mut submit = h_flex().gap(px(8.));
        if self.snapshot.campaign_can_submit {
            for (index, session) in
                self.snapshot.succeeded_sessions.iter().enumerate()
            {
                let id = session.id.clone();
                submit = submit.child(
                    Button::new(
                        SharedString::from(format!("camp-submit-{index}")),
                        format!(
                            "{} · {}",
                            self.labels.campaign_submit, session.title
                        ),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::SubmitCampaign(id.clone()));
                        },
                    )),
                );
            }
        }
        page = page.child(submit);
        if !self.snapshot.notice.is_empty() {
            page = page.child(
                div()
                    .text_color(self.theme.ink())
                    .child(SharedString::from(self.snapshot.notice.clone())),
            );
        }
        scroll_area("campaign-page", &self.theme)
            .size_full()
            .child(page)
    }

    fn tv_cards(
        &self,
        cards: &[TvCard],
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut grid = div().flex().flex_row().flex_wrap().gap(px(12.));
        for (index, card) in cards.iter().enumerate() {
            if card.workflow.to_ascii_lowercase().contains("canvas") {
                continue;
            }
            let id = card.id;
            let mut tile = self
                .card(("camp-tv", index), card.title.clone())
                .w(px(140.))
                .rounded(px(16.))
                .bg(self.theme.card())
                .overflow_hidden()
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::OpenTv(id));
                }));
            if let Some(image) = self.images.get(&card.cover) {
                tile = tile.child(fitted_image(image.clone(), 140., 140.));
            }
            tile = tile.child(
                div()
                    .p(px(8.))
                    .text_color(self.theme.ink())
                    .child(SharedString::from(card.title.clone())),
            );
            grid = grid.child(tile);
        }
        grid
    }
}

impl VideoDesk {
    fn campaign_body(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut col = v_flex().gap(px(8.));
        for (index, block) in parse_campaign_html(&self.snapshot.campaign_html)
            .into_iter()
            .enumerate()
        {
            match block {
                HtmlBlock::Heading(text) => {
                    col = col.child(
                        div()
                            .text_color(self.theme.title_ink())
                            .child(SharedString::from(text)),
                    );
                }
                HtmlBlock::Para(text) | HtmlBlock::Item(text) => {
                    col = col.child(
                        div()
                            .text_color(self.theme.ink())
                            .child(SharedString::from(text)),
                    );
                }
                HtmlBlock::Link { href, text } => {
                    col = col.child(
                        Button::new(
                            SharedString::from(format!("camp-link-{index}")),
                            text,
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::OpenUrl(href.clone()));
                            },
                        )),
                    );
                }
                HtmlBlock::Image(src) => {
                    if let Some(image) = self.images.get(&src) {
                        col =
                            col.child(fitted_image(image.clone(), 320., 180.));
                    } else {
                        col = col.child(
                            div()
                                .text_color(self.theme.muted())
                                .child(SharedString::from(src)),
                        );
                    }
                }
            }
        }
        col
    }
}

enum HtmlBlock {
    Heading(String),
    Para(String),
    Item(String),
    Link { href: String, text: String },
    Image(String),
}

fn parse_campaign_html(html: &str) -> Vec<HtmlBlock> {
    let mut blocks = Vec::new();
    let mut rest = html;
    let mut buf = String::new();
    let mut kind = HtmlBlock::Para(String::new());
    while let Some(start) = rest.find('<') {
        buf.push_str(&rest[..start]);
        let Some(end) = rest[start..].find('>') else {
            break;
        };
        let tag = rest[start + 1..start + end].trim();
        let closing = tag.starts_with('/');
        let name = tag
            .trim_start_matches('/')
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        if name == "br" {
            buf.push('\n');
        } else if name == "img" {
            flush_block(&mut blocks, &mut kind, &mut buf);
            if let Some(src) = attr(tag, "src") {
                blocks.push(HtmlBlock::Image(src));
            }
        } else if name == "a" && !closing {
            flush_block(&mut blocks, &mut kind, &mut buf);
            kind = HtmlBlock::Link {
                href: attr(tag, "href").unwrap_or_default(),
                text: String::new(),
            };
        } else if matches!(name.as_str(), "h1" | "h2" | "h3") && !closing {
            flush_block(&mut blocks, &mut kind, &mut buf);
            kind = HtmlBlock::Heading(String::new());
        } else if name == "li" && !closing {
            flush_block(&mut blocks, &mut kind, &mut buf);
            kind = HtmlBlock::Item(String::new());
        } else if closing
            && matches!(
                name.as_str(),
                "p" | "h1" | "h2" | "h3" | "li" | "a" | "div"
            )
        {
            flush_block(&mut blocks, &mut kind, &mut buf);
        } else if name == "p" && !closing {
            flush_block(&mut blocks, &mut kind, &mut buf);
            kind = HtmlBlock::Para(String::new());
        }
        rest = &rest[start + end + 1..];
    }
    buf.push_str(rest);
    flush_block(&mut blocks, &mut kind, &mut buf);
    if blocks.is_empty() && !html.trim().is_empty() {
        blocks.push(HtmlBlock::Para(strip_tags(html)));
    }
    blocks
}

fn flush_block(
    blocks: &mut Vec<HtmlBlock>,
    kind: &mut HtmlBlock,
    buf: &mut String,
) {
    let text = buf.trim().to_string();
    buf.clear();
    if text.is_empty() && !matches!(kind, HtmlBlock::Link { .. }) {
        *kind = HtmlBlock::Para(String::new());
        return;
    }
    let block = match kind {
        HtmlBlock::Heading(_) => HtmlBlock::Heading(text),
        HtmlBlock::Item(_) => HtmlBlock::Item(format!("• {text}")),
        HtmlBlock::Link { href, .. } => HtmlBlock::Link {
            href: href.clone(),
            text: if text.is_empty() { href.clone() } else { text },
        },
        HtmlBlock::Image(_) | HtmlBlock::Para(_) => HtmlBlock::Para(text),
    };
    if !matches!(&block, HtmlBlock::Para(value) if value.is_empty()) {
        blocks.push(block);
    }
    *kind = HtmlBlock::Para(String::new());
}

fn attr(tag: &str, key: &str) -> Option<String> {
    let folded = tag.to_ascii_lowercase();
    let needle = format!("{key}=");
    let start = folded.find(&needle)? + needle.len();
    let raw = tag.get(start..)?.trim();
    let quote = raw.chars().next()?;
    if quote == '"' || quote == '\'' {
        let rest = raw.get(1..)?;
        let end = rest.find(quote)?;
        Some(rest[..end].to_string())
    } else {
        Some(
            raw.split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .to_string(),
        )
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}
