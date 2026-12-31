//! Video home: hero, campaign ring, dual-mode composer, TV and recents.

use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, ControlVariant, IconButton, PageColumn,
    SegmentedControl, SegmentedOption, SelectField, Switch, Text,
    TextAreaField, TextField, TextRole, Title, TitleLevel, anchor_trigger,
    filter_chip, icons, popover, scroll_area,
};
use gpui::{
    AnyElement, Context, Div, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder,
    px,
};

use super::{ComposerMenu, VideoDesk, fitted_image};
use crate::looks::{LOOK_PRESETS, look_label};
use crate::model::{DramaWorkflow, HomeTab, TvChannel, VideoAction, VideoMode};

impl VideoDesk {
    pub(super) fn render_home(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let mut page = PageColumn::new().child(self.hero());
        if let Some(campaigns) = self.campaign_ring(cx) {
            page = page.child(campaigns);
        }
        page = page.child(self.composer(cx));
        if !self.snapshot.ffmpeg_ready {
            page = page.child(self.banner(self.labels.ffmpeg_missing.clone()));
        }
        if !self.snapshot.notice.is_empty() {
            page = page.child(
                self.banner(SharedString::from(self.snapshot.notice.clone())),
            );
        }
        page = page.child(self.home_tabs(cx));
        page = page.child(match self.snapshot.tab {
            HomeTab::Tv => self.tv_grid(cx).into_any_element(),
            HomeTab::Recent => self.recent_grid(cx).into_any_element(),
        });
        if let Some(detail) = &self.snapshot.tv_detail {
            page = page.child(self.tv_detail(detail, cx));
        }
        let mut root = div().size_full().child(
            scroll_area("video-home", &self.theme)
                .size_full()
                .child(page),
        );
        if let Some(overlay) = self.composer_overlay(window, cx) {
            root = root.child(overlay);
        }
        root
    }

    fn hero(&self) -> impl IntoElement {
        let headline = if self.snapshot.mode == VideoMode::Clip {
            self.labels.hero_clip.clone()
        } else {
            self.labels.hero_drama.clone()
        };
        let hint = if self.snapshot.mode == VideoMode::Clip {
            self.labels.hint_clip.clone()
        } else {
            self.labels.hint_drama.clone()
        };
        v_flex()
            .w_full()
            .items_center()
            .gap(px(8.))
            .pt(px(12.))
            .child(
                Title::new(TitleLevel::Hero, headline)
                    .theme(self.theme)
                    .text_center(),
            )
            .child(
                Text::new(TextRole::Meta, hint)
                    .theme(self.theme)
                    .text_center(),
            )
    }

    fn campaign_ring(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<impl IntoElement> {
        if self.snapshot.campaigns.is_empty() {
            return None;
        }
        let count = self.snapshot.campaigns.len();
        if count == 1 {
            return Some(
                self.campaign_tile(0, 520., 196., cx).into_any_element(),
            );
        }
        let center = self.carousel_index % count;
        let prev = (center + count - 1) % count;
        let next = (center + 1) % count;
        Some(
            h_flex()
                .w_full()
                .justify_center()
                .items_center()
                .gap(px(12.))
                .child(self.campaign_tile(prev, 220., 124., cx))
                .child(self.campaign_tile(center, 420., 196., cx))
                .child(self.campaign_tile(next, 220., 124., cx))
                .into_any_element(),
        )
    }

    fn campaign_tile(
        &self,
        index: usize,
        width: f32,
        height: f32,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let card = &self.snapshot.campaigns[index];
        let id = card.id;
        let show_in_list = card.show_in_list;
        let link = card.link_url.clone();
        let count = self.snapshot.campaigns.len();
        let center = if count == 0 {
            0
        } else {
            self.carousel_index % count
        };
        let mut tile = self
            .card(("campaign", index), card.title.clone())
            .w(px(width))
            .rounded(px(16.))
            .bg(self.theme.card())
            .overflow_hidden()
            .on_click(cx.listener(move |this, _, _, cx| {
                if count > 1 && index != center {
                    this.carousel_index = index;
                    cx.notify();
                    return;
                }
                if show_in_list {
                    cx.emit(VideoAction::OpenCampaign(id));
                } else if !link.trim().is_empty() {
                    cx.emit(VideoAction::OpenUrl(link.clone()));
                }
            }));
        if let Some(image) = self.images.get(&card.poster) {
            tile = tile.child(
                div()
                    .relative()
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(16.))
                    .overflow_hidden()
                    .child(fitted_image(image.clone(), width, height))
                    .child(
                        div()
                            .absolute()
                            .left(px(0.))
                            .right(px(0.))
                            .bottom(px(0.))
                            .px(px(14.))
                            .py(px(10.))
                            .bg(self.theme.card().opacity(0.72))
                            .child(
                                Text::new(
                                    TextRole::Body,
                                    SharedString::from(card.title.clone()),
                                )
                                .theme(self.theme)
                                .truncate(),
                            ),
                    ),
            );
        } else {
            tile = tile.child(
                div()
                    .w(px(width))
                    .h(px(height))
                    .rounded(px(16.))
                    .bg(self.theme.soft())
                    .flex()
                    .items_end()
                    .px(px(14.))
                    .py(px(10.))
                    .child(
                        Text::new(
                            TextRole::Body,
                            SharedString::from(card.title.clone()),
                        )
                        .theme(self.theme)
                        .truncate(),
                    ),
            );
        }
        tile
    }

    fn composer(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let send = if self.snapshot.mode == VideoMode::Clip {
            self.labels.send_clip.clone()
        } else {
            self.labels.send_storyboard.clone()
        };
        let placeholder = if self.snapshot.mode == VideoMode::Clip {
            self.labels.placeholder_clip.clone()
        } else {
            match self.snapshot.workflow {
                DramaWorkflow::Script => self.labels.placeholder_script.clone(),
                DramaWorkflow::Novel => self.labels.placeholder_novel.clone(),
                DramaWorkflow::Idea => self.labels.placeholder_idea.clone(),
            }
        };
        v_flex()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .gap(px(8.))
            .p(px(12.))
            .rounded(self.theme.radius_composer())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(self.attach_row(cx))
            .when(!self.snapshot.document_name.is_empty(), |col| {
                col.child(
                    filter_chip(
                        "video-document",
                        format!(
                            "{} · {}",
                            self.labels.document, self.snapshot.document_name
                        ),
                        true,
                        &self.theme,
                    )
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(VideoAction::PersistDraft(String::new()));
                        },
                    )),
                )
            })
            .when(self.snapshot.mention_open, |col| {
                col.child(self.mention_menu(cx))
            })
            .when(
                self.snapshot.mode == VideoMode::Drama
                    && !self.snapshot.skill_ids.is_empty(),
                |col| col.child(self.skill_chip_row(cx)),
            )
            .child(
                div().w_full().h(px(112.)).child(
                    TextAreaField::new(
                        "video-draft",
                        placeholder.clone(),
                        self.draft.clone(),
                    )
                    .placeholder(placeholder)
                    .height(px(112.))
                    .quiet()
                    .theme(self.theme),
                ),
            )
            .child(self.composer_toolbar(cx, send))
    }

    fn composer_overlay(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let (scope, anchor, content) = if self.mode_open {
            (
                "video-mode-menu",
                "video-mode-trigger",
                self.mode_menu(cx).into_any_element(),
            )
        } else if self.prefs_open {
            (
                "video-prefs-menu",
                "video-prefs-trigger",
                self.prefs_panel(cx).into_any_element(),
            )
        } else if self.workflow_open {
            (
                "video-workflow-menu",
                "video-workflow-trigger",
                self.workflow_menu(cx).into_any_element(),
            )
        } else if self.skill_create_open {
            (
                "video-skill-create",
                "video-skill-trigger",
                self.skill_create_panel(cx).into_any_element(),
            )
        } else if self.skill_open && self.snapshot.mode == VideoMode::Drama {
            (
                "video-skill-menu",
                "video-skill-trigger",
                self.skill_chips(cx).into_any_element(),
            )
        } else if self.look_open {
            (
                "video-look-menu",
                "video-look-trigger",
                self.look_row(cx).into_any_element(),
            )
        } else {
            return None;
        };
        let panel =
            popover(scope, anchor, content, &self.ui, window, cx, false);
        if let Some(kind) = self.model_menu.filter(|_| self.prefs_open) {
            let (menu_scope, menu_anchor) = match kind {
                "llm" => ("video-llm-menu", "video-llm-trigger"),
                "image" => ("video-image-menu", "video-image-trigger"),
                _ => ("video-video-menu", "video-video-trigger"),
            };
            return Some(
                div()
                    .child(panel)
                    .child(popover(
                        menu_scope,
                        menu_anchor,
                        self.model_menu_panel(kind, cx).into_any_element(),
                        &self.ui,
                        window,
                        cx,
                        false,
                    ))
                    .into_any_element(),
            );
        }
        Some(panel)
    }

    fn composer_toolbar(
        &self,
        cx: &Context<'_, Self>,
        send: SharedString,
    ) -> impl IntoElement {
        let mode_label = if self.snapshot.mode == VideoMode::Clip {
            self.labels.mode_clip.clone()
        } else {
            self.labels.mode_drama.clone()
        };
        let workflow_label = match self.snapshot.workflow {
            DramaWorkflow::Script => self.labels.workflow_script.clone(),
            DramaWorkflow::Novel => self.labels.workflow_novel.clone(),
            DramaWorkflow::Idea => self.labels.workflow_idea.clone(),
        };
        let look_label = self.look_label();
        let look_selected = !self.snapshot.look.trim().is_empty();
        h_flex()
            .w_full()
            .gap(px(4.))
            .items_center()
            .child(anchor_trigger(
                Button::new("video-mode", mode_label)
                    .ghost()
                    .pill(true)
                    .theme(self.theme)
                    .size(ControlSize::Small)
                    .height(px(34.))
                    .icon(if self.snapshot.mode == VideoMode::Clip {
                        icons::workflow().size(px(14.))
                    } else {
                        icons::sparkles().size(px(14.))
                    })
                    .trailing_icon(icons::chevron_down().size(px(12.)))
                    .toggled(self.mode_open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_menu(ComposerMenu::Mode, cx);
                    }))
                    .into_any_element(),
                "video-mode-trigger",
                &self.ui,
            ))
            .child(anchor_trigger(
                Button::new("video-prefs", self.prefs_summary())
                    .ghost()
                    .pill(true)
                    .theme(self.theme)
                    .size(ControlSize::Small)
                    .height(px(34.))
                    .icon(
                        icons::sliders_horizontal()
                            .size(px(13.))
                            .text_color(self.theme.muted()),
                    )
                    .toggled(self.prefs_open)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_menu(ComposerMenu::Prefs, cx);
                    }))
                    .into_any_element(),
                "video-prefs-trigger",
                &self.ui,
            ))
            .when(self.snapshot.mode == VideoMode::Drama, |row| {
                row.child(anchor_trigger(
                    Button::new("video-workflow", workflow_label)
                        .ghost()
                        .pill(true)
                        .theme(self.theme)
                        .size(ControlSize::Small)
                        .height(px(34.))
                        .icon(match self.snapshot.workflow {
                            DramaWorkflow::Script => {
                                icons::file_text().size(px(14.))
                            }
                            DramaWorkflow::Novel => icons::book().size(px(14.)),
                            DramaWorkflow::Idea => {
                                icons::sparkles().size(px(14.))
                            }
                        })
                        .trailing_icon(
                            icons::chevron_down()
                                .size(px(12.))
                                .text_color(self.theme.muted()),
                        )
                        .toggled(self.workflow_open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_menu(ComposerMenu::Workflow, cx);
                        }))
                        .into_any_element(),
                    "video-workflow-trigger",
                    &self.ui,
                ))
                .child(
                    IconButton::new(
                        "video-skill",
                        self.labels.skill.clone(),
                        icons::star().size(px(14.)),
                    )
                    .theme(self.theme)
                    .extent(px(34.))
                    .anchor("video-skill-trigger", &self.ui)
                    .on_click(cx.listener(
                        |this, _, _, cx| {
                            this.toggle_menu(ComposerMenu::Skill, cx);
                        },
                    )),
                )
            })
            .child(if look_selected {
                anchor_trigger(
                    Button::new("video-look", look_label)
                        .ghost()
                        .pill(true)
                        .theme(self.theme)
                        .size(ControlSize::Small)
                        .height(px(34.))
                        .icon(icons::sparkles().size(px(14.)))
                        .toggled(self.look_open)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toggle_menu(ComposerMenu::Look, cx);
                        }))
                        .into_any_element(),
                    "video-look-trigger",
                    &self.ui,
                )
                .into_any_element()
            } else {
                IconButton::new(
                    "video-look",
                    self.labels.look.clone(),
                    icons::sparkles().size(px(14.)),
                )
                .theme(self.theme)
                .extent(px(34.))
                .anchor("video-look-trigger", &self.ui)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.toggle_menu(ComposerMenu::Look, cx);
                }))
                .into_any_element()
            })
            .child(div().flex_1())
            .child(
                IconButton::new(
                    "video-send",
                    send,
                    icons::arrow_up().size(px(14.)),
                )
                .variant(ControlVariant::Primary)
                .theme(self.theme)
                .extent(px(34.))
                .disabled(self.draft_text(cx).trim().is_empty())
                .on_click(cx.listener(|this, _, _, cx| {
                    if this.draft_text(cx).trim().is_empty() {
                        return;
                    }
                    cx.emit(VideoAction::PersistDraft(this.draft_text(cx)));
                    cx.emit(VideoAction::Submit);
                })),
            )
    }

    fn mode_menu(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        self.menu_panel(188.)
            .child(self.menu_row(
                "mode-drama",
                self.labels.mode_drama.clone(),
                icons::sparkles().size(px(14.)),
                self.snapshot.mode == VideoMode::Drama,
                cx,
                |this, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetMode(VideoMode::Drama));
                },
            ))
            .child(self.menu_row(
                "mode-clip",
                self.labels.mode_clip.clone(),
                icons::workflow().size(px(14.)),
                self.snapshot.mode == VideoMode::Clip,
                cx,
                |this, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetMode(VideoMode::Clip));
                },
            ))
    }

    fn menu_panel(&self, width: f32) -> Div {
        v_flex()
            .w(px(width))
            .gap(px(2.))
            .p(px(6.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
    }

    fn menu_row(
        &self,
        id: impl Into<gpui::ElementId>,
        label: SharedString,
        icon: impl IntoElement,
        active: bool,
        cx: &Context<'_, Self>,
        on_pick: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        let mut row = self
            .card(id, label.clone())
            .w_full()
            .h(px(34.))
            .px(px(8.))
            .rounded(self.theme.radius_tile())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_click(cx.listener(move |this, _, _, cx| {
                on_pick(this, cx);
                cx.notify();
            }));
        if active {
            row = row.bg(self.theme.soft());
        }
        row.child(icon).child(
            Text::new(TextRole::Body, label)
                .theme(self.theme)
                .truncate(),
        )
    }

    fn model_pick_row(
        &self,
        id: impl Into<gpui::ElementId>,
        label: SharedString,
        active: bool,
        cx: &Context<'_, Self>,
        on_pick: impl Fn(&mut Self, &mut Context<'_, Self>) + 'static,
    ) -> impl IntoElement {
        let mut row = self
            .card(id, label.clone())
            .w_full()
            .h(px(34.))
            .px(px(8.))
            .rounded(self.theme.radius_tile())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_click(cx.listener(move |this, _, _, cx| {
                on_pick(this, cx);
                cx.notify();
            }));
        if active {
            row = row.bg(self.theme.soft()).child(
                icons::check().size(px(14.)).text_color(self.theme.ink()),
            );
        } else {
            row = row.child(div().w(px(14.)).h(px(14.)));
        }
        row.child(
            Text::new(TextRole::Body, label)
                .theme(self.theme)
                .truncate(),
        )
    }

    fn look_label(&self) -> SharedString {
        look_label(&self.snapshot.look).map_or_else(
            || {
                if self.snapshot.look.trim().is_empty() {
                    self.labels.look.clone()
                } else {
                    self.labels.look_custom.clone()
                }
            },
            SharedString::from,
        )
    }

    fn prefs_summary(&self) -> SharedString {
        let ratio = if self.snapshot.aspect == "smart" {
            "智能"
        } else {
            self.snapshot.aspect.as_str()
        };
        if self.snapshot.mode == VideoMode::Clip {
            return SharedString::from(format!(
                "{} · {} · {}s",
                ratio,
                self.snapshot.resolution.to_uppercase(),
                self.snapshot.duration
            ));
        }
        if self.snapshot.auto_plan {
            return self.labels.auto.clone();
        }
        SharedString::from(format!(
            "{} · {}",
            ratio,
            self.snapshot.resolution.to_uppercase()
        ))
    }

    fn workflow_menu(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        self.menu_panel(188.)
            .child(self.menu_row(
                "wf-idea",
                self.labels.workflow_idea.clone(),
                icons::sparkles().size(px(14.)),
                self.snapshot.workflow == DramaWorkflow::Idea,
                cx,
                |this, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetWorkflow(DramaWorkflow::Idea));
                },
            ))
            .child(self.menu_row(
                "wf-script",
                self.labels.workflow_script.clone(),
                icons::file_text().size(px(14.)),
                self.snapshot.workflow == DramaWorkflow::Script,
                cx,
                |this, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetWorkflow(DramaWorkflow::Script));
                },
            ))
            .child(self.menu_row(
                "wf-novel",
                self.labels.workflow_novel.clone(),
                icons::book().size(px(14.)),
                self.snapshot.workflow == DramaWorkflow::Novel,
                cx,
                |this, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetWorkflow(DramaWorkflow::Novel));
                },
            ))
    }

    fn skill_chip_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut row = h_flex().gap(px(6.)).flex_wrap();
        for id in &self.snapshot.skill_ids {
            let skill_id = id.clone();
            let label = self
                .snapshot
                .skill_catalog
                .iter()
                .find(|skill| skill.id == *id || skill.display_name == *id)
                .map_or_else(|| id.clone(), |skill| skill.display_name.clone());
            row = row.child(
                filter_chip(
                    SharedString::from(format!("skill-chip-{id}")),
                    label,
                    true,
                    &self.theme,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::SetSkill(skill_id.clone()));
                })),
            );
        }
        row
    }

    fn skill_chips(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let tab = self.snapshot.skill_tab.as_str();
        let query = self.skill_query_text(cx).to_lowercase();
        let mut tabs = h_flex().gap(px(4.));
        for (id, title) in [
            ("all", self.labels.skill_tab_all.clone()),
            ("hub", self.labels.skill_tab_hub.clone()),
            ("mine", self.labels.skill_tab_mine.clone()),
        ] {
            tabs = tabs.child(
                filter_chip(
                    SharedString::from(format!("skill-tab-{id}")),
                    title,
                    tab == id,
                    &self.theme,
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::SetSkillTab(id.into()));
                })),
            );
        }
        let mut panel = v_flex()
            .w(px(400.))
            .gap(px(8.))
            .p(px(10.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(tabs)
            .child(
                TextField::new(
                    "video-skill-search",
                    "",
                    self.skill_query.clone(),
                )
                .placeholder(self.labels.skill_search.clone())
                .quiet()
                .theme(self.theme),
            )
            .child(
                Text::new(
                    TextRole::Meta,
                    if self.snapshot.skill_ids.is_empty() {
                        self.labels.skill_default.to_string()
                    } else {
                        format!(
                            "{} {}",
                            self.snapshot.skill_ids.len(),
                            self.labels.skill_selected
                        )
                    },
                )
                .theme(self.theme),
            );
        if tab == "hub" {
            if !self.snapshot.signed_in {
                panel = panel.child(
                    Text::new(TextRole::Meta, self.labels.skill_login.clone())
                        .theme(self.theme),
                );
            } else if self.snapshot.hub_skills.is_empty() {
                panel = panel.child(
                    Text::new(
                        TextRole::Meta,
                        self.labels.skill_hub_empty.clone(),
                    )
                    .theme(self.theme),
                );
            } else {
                for skill in &self.snapshot.hub_skills {
                    if !query.is_empty()
                        && !skill.display_name.to_lowercase().contains(&query)
                        && !skill.name.to_lowercase().contains(&query)
                    {
                        continue;
                    }
                    panel = panel.child(self.hub_skill_row(skill, cx));
                }
            }
        } else {
            let source = if tab == "mine" { "user" } else { "" };
            let mut any = false;
            for (index, skill) in self.snapshot.skill_catalog.iter().enumerate()
            {
                if tab == "mine" && skill.source != "user" {
                    continue;
                }
                if tab == "all" && skill.source == "user" {
                    continue;
                }
                if !query.is_empty()
                    && !skill.display_name.to_lowercase().contains(&query)
                    && !skill.name.to_lowercase().contains(&query)
                    && !skill.description.to_lowercase().contains(&query)
                {
                    continue;
                }
                any = true;
                panel = panel.child(self.local_skill_row(index, skill, cx));
            }
            if tab == "mine" {
                for skill in &self.snapshot.mine_skills {
                    any = true;
                    panel = panel.child(self.hub_skill_row(skill, cx));
                    let id = skill.id;
                    panel = panel.child(
                        Button::new(
                            SharedString::from(format!("hub-unpublish-{id}")),
                            self.labels.skill_unpublish.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::UnpublishHubSkill(id));
                            },
                        )),
                    );
                }
            }
            if !any {
                panel = panel.child(
                    Text::new(
                        TextRole::Meta,
                        if source == "user" {
                            self.labels.skill_mine_empty.clone()
                        } else {
                            self.labels.skill_empty.clone()
                        },
                    )
                    .theme(self.theme),
                );
            }
        }
        panel = panel.child(
            h_flex()
                .gap(px(8.))
                .child(
                    Button::new(
                        "skill-create",
                        self.labels.skill_create.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |this, _, _, cx| {
                            this.skill_open = false;
                            this.skill_create_open = true;
                            cx.notify();
                        },
                    )),
                )
                .child(
                    Button::new(
                        "skill-import",
                        self.labels.skill_import.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(VideoAction::ImportSkill);
                        },
                    )),
                ),
        );
        scroll_area("video-skill-scroll", &self.theme)
            .h(px(560.))
            .child(panel)
    }

    fn local_skill_row(
        &self,
        index: usize,
        skill: &crate::model::SkillCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = skill.id.clone();
        let selected = self.snapshot.skill_ids.iter().any(|item| {
            item == &skill.id
                || item == &skill.display_name
                || item == &skill.name
        });
        let mut row = self
            .card(
                SharedString::from(format!("skill-{index}")),
                skill.display_name.clone(),
            )
            .w_full()
            .px(px(8.))
            .py(px(6.))
            .rounded(self.theme.radius_tile())
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_click(cx.listener({
                let id = id.clone();
                move |_, _, _, cx| {
                    cx.emit(VideoAction::SetSkill(id.clone()));
                }
            }));
        if selected {
            row = row.bg(self.theme.soft());
        }
        row = row.child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    Text::new(
                        TextRole::Body,
                        SharedString::from(skill.display_name.clone()),
                    )
                    .theme(self.theme),
                )
                .child(if selected {
                    icons::check()
                        .size(px(14.))
                        .text_color(self.theme.ink())
                        .into_any_element()
                } else {
                    div().w(px(14.)).h(px(14.)).into_any_element()
                }),
        );
        if !skill.description.trim().is_empty() {
            row = row.child(
                Text::new(
                    TextRole::Meta,
                    SharedString::from(skill.description.clone()),
                )
                .theme(self.theme),
            );
        }
        if skill.source == "user" {
            let publish_id = id.clone();
            let delete_id = id;
            row = row.child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            SharedString::from(format!(
                                "skill-publish-{index}"
                            )),
                            self.labels.skill_publish.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::PublishSkill(
                                    publish_id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("skill-delete-{index}")),
                            self.labels.delete.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::DeleteSkill(
                                    delete_id.clone(),
                                ));
                            },
                        )),
                    ),
            );
        }
        row
    }

    fn hub_skill_row(
        &self,
        skill: &crate::model::HubSkillCard,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let id = skill.id;
        let liked = skill.liked;
        v_flex()
            .w_full()
            .gap(px(4.))
            .p(px(8.))
            .rounded(self.theme.radius_tile())
            .child(
                Text::new(
                    TextRole::Body,
                    SharedString::from(
                        if skill.display_name.trim().is_empty() {
                            skill.name.clone()
                        } else {
                            skill.display_name.clone()
                        },
                    ),
                )
                .theme(self.theme),
            )
            .child(
                Text::new(
                    TextRole::Meta,
                    SharedString::from(skill.description.clone()),
                )
                .theme(self.theme),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .child(
                        Button::new(
                            SharedString::from(format!("hub-install-{id}")),
                            self.labels.skill_install.clone(),
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::InstallHubSkill(id));
                            },
                        )),
                    )
                    .child(
                        Text::new(
                            TextRole::Caption,
                            format!(
                                "{} · {}",
                                skill.like_count, skill.install_count
                            ),
                        )
                        .theme(self.theme),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("hub-like-{id}")),
                            if liked {
                                self.labels.skill_unlike.clone()
                            } else {
                                self.labels.skill_like.clone()
                            },
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::LikeHubSkill(id, !liked));
                            },
                        )),
                    ),
            )
    }

    fn skill_create_panel(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        v_flex()
            .w(px(400.))
            .gap(px(8.))
            .p(px(12.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(
                Text::new(TextRole::Caption, self.labels.skill_create.clone())
                    .theme(self.theme),
            )
            .child(
                TextField::new(
                    "skill-create-name",
                    self.labels.skill_create.clone(),
                    self.skill_name.clone(),
                )
                .placeholder(self.labels.skill_search.clone())
                .theme(self.theme),
            )
            .child(
                div().h(px(120.)).child(
                    TextAreaField::new(
                        "skill-create-body",
                        "导演说明与 playbook",
                        self.skill_body.clone(),
                    )
                    .placeholder("导演说明与 playbook")
                    .height(px(120.))
                    .theme(self.theme),
                ),
            )
            .child(
                Button::new("skill-create-save", "保存")
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.skill_create_open = false;
                        cx.emit(VideoAction::CreateSkill);
                    })),
            )
    }

    fn prefs_panel(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let locked =
            self.snapshot.mode == VideoMode::Drama && self.snapshot.auto_plan;
        let image_kind = self.snapshot.mode == VideoMode::Drama
            && self.snapshot.media_kind == "image";
        scroll_area("video-prefs-scroll", &self.theme)
            .h(px(520.))
            .child(
                v_flex()
                    .w(px(448.))
                    .gap(px(12.))
                    .p(px(14.))
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .when(self.snapshot.mode == VideoMode::Drama, |col| {
                        col.child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .child(
                                    Text::new(
                                        TextRole::Body,
                                        self.labels.auto.clone(),
                                    )
                                    .theme(self.theme),
                                )
                                .child(
                                    Switch::new(
                                        "auto-plan",
                                        self.labels.auto.clone(),
                                        self.snapshot.auto_plan,
                                    )
                                    .theme(self.theme)
                                    .on_change(cx.listener(
                                        |_, _, _, cx| {
                                            cx.emit(
                                                VideoAction::ToggleAutoPlan,
                                            );
                                        },
                                    )),
                                ),
                        )
                    })
                    .when(self.snapshot.mode == VideoMode::Drama, |col| {
                        col.child(self.media_kind_tabs(cx))
                    })
                    .when(locked, |col| {
                        col.child(
                            Text::new(
                                TextRole::Meta,
                                "已开启自动，比例与模型选项已锁定；提交时使用当前已选配置。",
                            )
                            .theme(self.theme),
                        )
                    })
                    .child(self.aspect_row(cx, locked))
                    .child(self.model_row(cx, locked, image_kind))
                    .when(!image_kind, |col| {
                        col.child(self.resolution_row(cx, locked))
                    })
                    .when(!image_kind, |col| col.child(self.fps_row(cx, locked)))
                    .when(self.snapshot.mode == VideoMode::Clip, |col| {
                        col.child(self.duration_row(cx))
                    }),
            )
    }

    fn media_kind_tabs(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        h_flex()
            .gap(px(6.))
            .child(
                filter_chip(
                    "media-image",
                    "图片",
                    self.snapshot.media_kind == "image",
                    &self.theme,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(VideoAction::SetMediaKind("image".into()));
                })),
            )
            .child(
                filter_chip(
                    "media-video",
                    "视频",
                    self.snapshot.media_kind != "image",
                    &self.theme,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(VideoAction::SetMediaKind("video".into()));
                })),
            )
    }

    fn look_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let none_selected = self.snapshot.look.trim().is_empty();
        let categories = [
            ("all", self.labels.look_all.clone()),
            ("liveAction", self.labels.look_live.clone()),
            ("genreMood", self.labels.look_genre.clone()),
            ("animation", self.labels.look_anim.clone()),
            ("illustration", self.labels.look_illust.clone()),
            ("crafted", self.labels.look_craft.clone()),
        ];
        let mut chips = h_flex().gap(px(4.)).flex_wrap();
        for (id, title) in categories.clone() {
            chips = chips.child(
                filter_chip(
                    SharedString::from(format!("look-cat-{id}")),
                    title,
                    self.look_category == id,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.look_category = id;
                        cx.notify();
                    },
                )),
            );
        }
        let mut panel = v_flex()
            .w(px(400.))
            .gap(px(10.))
            .p(px(10.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.card())
            .border_1()
            .border_color(self.theme.hairline())
            .child(
                filter_chip(
                    "look-none",
                    self.labels.look_none.clone(),
                    none_selected,
                    &self.theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.close_menus(cx);
                    cx.emit(VideoAction::SetLook(String::new()));
                })),
            )
            .child(
                Text::new(
                    TextRole::Meta,
                    "画风锁定人物、场景与成片的统一媒介，可与 Skill 同时使用。可不选。",
                )
                .theme(self.theme),
            )
            .child(
                TextField::new("video-look-search", "", self.look_query.clone())
                    .placeholder(self.labels.look_search.clone())
                    .quiet()
                    .theme(self.theme),
            )
            .child(chips);
        let query = self.look_query_text(cx).to_lowercase();
        let mut matched = 0_usize;
        if query.is_empty() && self.look_category == "all" {
            let mut featured = h_flex().gap(px(6.)).flex_wrap();
            for key in ["cinematic", "anime", "cyberpunk", "inkWash"] {
                if let Some(preset) =
                    LOOK_PRESETS.iter().find(|preset| preset.key == key)
                {
                    featured =
                        featured.child(self.look_featured_chip(preset, cx));
                }
            }
            panel = panel.child(
                v_flex()
                    .gap(px(6.))
                    .child(
                        Text::new(TextRole::Caption, "常用").theme(self.theme),
                    )
                    .child(featured),
            );
        }
        for (category, title) in categories.iter().skip(1) {
            if self.look_category != "all" && self.look_category != *category {
                continue;
            }
            let mut list = v_flex().gap(px(2.));
            let mut any = false;
            for preset in LOOK_PRESETS {
                if preset.category != *category {
                    continue;
                }
                if !query.is_empty()
                    && !preset.label.to_lowercase().contains(&query)
                    && !preset.key.to_lowercase().contains(&query)
                    && !preset.prompt.to_lowercase().contains(&query)
                {
                    continue;
                }
                any = true;
                matched = matched.saturating_add(1);
                list = list.child(self.look_item(preset, cx));
            }
            if any {
                let mut group = v_flex().gap(px(6.));
                if self.look_category == "all" {
                    group = group.child(
                        Text::new(TextRole::Caption, title.clone())
                            .theme(self.theme),
                    );
                }
                panel = panel.child(group.child(list));
            }
        }
        if matched == 0 {
            panel = panel.child(
                Text::new(TextRole::Meta, "没有匹配的画风").theme(self.theme),
            );
        }
        scroll_area("video-look-scroll", &self.theme)
            .h(px(520.))
            .child(panel)
    }

    fn look_selected(&self, preset: &crate::looks::LookPreset) -> bool {
        self.snapshot.look == preset.prompt || self.snapshot.look == preset.key
    }

    fn look_featured_chip(
        &self,
        preset: &crate::looks::LookPreset,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let prompt = preset.prompt;
        let selected = self.look_selected(preset);
        let mut chip = self
            .card(
                SharedString::from(format!("look-featured-{}", preset.key)),
                preset.label,
            )
            .h(px(32.))
            .px(px(8.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_menus(cx);
                let next = if this.look_selected_prompt(prompt) {
                    String::new()
                } else {
                    prompt.into()
                };
                cx.emit(VideoAction::SetLook(next));
            }));
        if selected {
            chip = chip.bg(self.theme.soft());
        }
        chip.child(self.look_swatch(preset))
            .child(Text::new(TextRole::Caption, preset.label).theme(self.theme))
    }

    fn look_item(
        &self,
        preset: &crate::looks::LookPreset,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let prompt = preset.prompt;
        let selected = self.look_selected(preset);
        let mut row = self
            .card(
                SharedString::from(format!("look-{}", preset.key)),
                preset.label,
            )
            .w_full()
            .h(px(40.))
            .px(px(8.))
            .rounded(self.theme.radius_tile())
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.close_menus(cx);
                let next = if this.look_selected_prompt(prompt) {
                    String::new()
                } else {
                    prompt.into()
                };
                cx.emit(VideoAction::SetLook(next));
            }));
        if selected {
            row = row.bg(self.theme.soft());
        }
        row.child(self.look_swatch(preset))
            .child(
                Text::new(TextRole::Body, preset.label)
                    .theme(self.theme)
                    .truncate(),
            )
            .child(if selected {
                icons::check()
                    .size(px(14.))
                    .text_color(self.theme.ink())
                    .into_any_element()
            } else {
                div().w(px(14.)).h(px(14.)).into_any_element()
            })
    }

    fn look_selected_prompt(&self, prompt: &str) -> bool {
        self.snapshot.look == prompt
    }

    fn look_swatch(
        &self,
        preset: &crate::looks::LookPreset,
    ) -> impl IntoElement {
        let key = format!("look:{}", preset.key);
        if let Some(image) = self.images.get(&key) {
            return div()
                .w(px(28.))
                .h(px(28.))
                .rounded(px(6.))
                .overflow_hidden()
                .border_1()
                .border_color(self.theme.hairline())
                .child(fitted_image(image.clone(), 28., 28.))
                .into_any_element();
        }
        let color = match preset.category {
            "genreMood" => self.theme.ink().opacity(0.55),
            "animation" => self.theme.muted(),
            "illustration" => self.theme.soft(),
            "crafted" => self.theme.hairline(),
            _ => self.theme.muted().opacity(0.7),
        };
        div()
            .w(px(28.))
            .h(px(28.))
            .rounded(px(6.))
            .bg(color)
            .border_1()
            .border_color(self.theme.hairline())
            .into_any_element()
    }

    fn aspect_row(
        &self,
        cx: &Context<'_, Self>,
        locked: bool,
    ) -> impl IntoElement {
        v_flex()
            .gap(px(6.))
            .when(locked, |col| col.opacity(0.55))
            .child(
                Text::new(TextRole::Caption, self.labels.aspect_pick.clone())
                    .theme(self.theme),
            )
            .child(
                h_flex()
                    .gap(px(4.))
                    .flex_wrap()
                    .child(self.aspect_chip(
                        "aspect-smart",
                        "smart",
                        locked,
                        cx,
                    ))
                    .child(self.aspect_chip("aspect-219", "21:9", locked, cx))
                    .child(self.aspect_chip("aspect-169", "16:9", locked, cx))
                    .child(self.aspect_chip("aspect-43", "4:3", locked, cx))
                    .child(self.aspect_chip("aspect-11", "1:1", locked, cx))
                    .child(self.aspect_chip("aspect-34", "3:4", locked, cx))
                    .child(self.aspect_chip("aspect-916", "9:16", locked, cx)),
            )
    }

    fn resolution_row(
        &self,
        cx: &Context<'_, Self>,
        locked: bool,
    ) -> impl IntoElement {
        let mut pills = h_flex().gap(px(4.));
        for (id, label, value) in resolution_choices(&self.snapshot.video_model)
        {
            let mut chip = filter_chip(
                id,
                label,
                self.snapshot.resolution.eq_ignore_ascii_case(value),
                &self.theme,
            );
            if !locked {
                chip = chip.on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::SetResolution(value.into()));
                }));
            }
            pills = pills.child(chip);
        }
        v_flex()
            .gap(px(6.))
            .when(locked, |col| col.opacity(0.55))
            .child(
                Text::new(TextRole::Caption, self.labels.resolution.clone())
                    .theme(self.theme),
            )
            .child(pills)
    }

    fn fps_row(
        &self,
        cx: &Context<'_, Self>,
        locked: bool,
    ) -> impl IntoElement {
        let mut chip =
            filter_chip("fps-24", "24", self.snapshot.fps == 24, &self.theme);
        if !locked {
            chip = chip.on_click(cx.listener(|_, _, _, cx| {
                cx.emit(VideoAction::SetFps(24));
            }));
        }
        v_flex()
            .gap(px(6.))
            .when(locked, |col| col.opacity(0.55))
            .child(
                Text::new(TextRole::Caption, self.labels.fps.clone())
                    .theme(self.theme),
            )
            .child(h_flex().gap(px(4.)).child(chip))
    }

    fn duration_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut ticks = h_flex().w_full().gap(px(2.)).items_end();
        for secs in duration_ticks(&self.snapshot.video_model) {
            let selected = self.snapshot.duration == secs;
            let height =
                f32::from(u8::try_from(secs).unwrap_or(4)).mul_add(1.6, 10.);
            ticks = ticks.child(
                self.card(
                    SharedString::from(format!("dur-{secs}")),
                    format!("{secs}s"),
                )
                .flex_1()
                .h(px(36.))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .gap(px(2.))
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(VideoAction::SetDuration(secs));
                }))
                .child(div().w_full().h(px(height)).rounded(px(2.)).bg(
                    if selected {
                        self.theme.muted()
                    } else {
                        self.theme.soft()
                    },
                ))
                .child(
                    Text::new(TextRole::Caption, format!("{secs}"))
                        .theme(self.theme),
                ),
            );
        }
        v_flex()
            .gap(px(6.))
            .child(
                Text::new(TextRole::Caption, self.labels.duration.clone())
                    .theme(self.theme),
            )
            .child(ticks)
            .child(
                Text::new(
                    TextRole::Caption,
                    format!(
                        "{} {}",
                        u64::from(self.snapshot.duration) * 900,
                        self.labels.credits_estimate
                    ),
                )
                .theme(self.theme),
            )
    }

    fn model_row(
        &self,
        cx: &Context<'_, Self>,
        locked: bool,
        image_kind: bool,
    ) -> impl IntoElement {
        let mut col =
            v_flex().gap(px(8.)).when(locked, |col| col.opacity(0.55));
        if image_kind {
            col = col.child(
                Text::new(TextRole::Caption, self.labels.model_image.clone())
                    .theme(self.theme),
            );
            col = col.child(self.model_select(
                "image",
                "video-image-trigger",
                self.labels.model_image.clone(),
                &self.snapshot.image_model,
                locked,
                cx,
            ));
        } else {
            col = col.child(
                Text::new(TextRole::Caption, self.labels.model_quality.clone())
                    .theme(self.theme),
            );
            col = col.child(self.model_select(
                "video",
                "video-video-trigger",
                self.labels.model_video.clone(),
                &self.snapshot.video_model,
                locked,
                cx,
            ));
        }
        if self.snapshot.mode == VideoMode::Drama {
            col = col.child(
                Text::new(TextRole::Caption, self.labels.model_llm.clone())
                    .theme(self.theme),
            );
            col = col.child(self.model_select(
                "llm",
                "video-llm-trigger",
                self.labels.model_llm.clone(),
                &self.snapshot.llm_model,
                locked,
                cx,
            ));
        }
        col
    }

    fn model_select(
        &self,
        kind: &'static str,
        anchor: &'static str,
        label: SharedString,
        current: &str,
        locked: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let value = if current.trim().is_empty() {
            self.labels.model_unset.to_string()
        } else {
            current.to_string()
        };
        let mut field = SelectField::new(
            SharedString::from(format!("video-{kind}-select")),
            label,
            value,
        )
        .theme(self.theme)
        .full_width()
        .expanded(self.model_menu == Some(kind))
        .anchor(anchor, &self.ui)
        .disabled(locked);
        if !locked {
            field = field.on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_model_menu(kind, cx);
            }));
        }
        v_flex().gap(px(6.)).child(field)
    }

    fn model_menu_panel(
        &self,
        kind: &str,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let (models, current, make): (
            &[String],
            &str,
            fn(String) -> VideoAction,
        ) = match kind {
            "llm" => (
                &self.snapshot.models_llm,
                self.snapshot.llm_model.as_str(),
                VideoAction::SetLlmModel,
            ),
            "image" => (
                &self.snapshot.models_image,
                self.snapshot.image_model.as_str(),
                VideoAction::SetImageModel,
            ),
            _ => (
                &self.snapshot.models_video,
                self.snapshot.video_model.as_str(),
                VideoAction::SetVideoModel,
            ),
        };
        let mut panel = self.menu_panel(320.);
        if models.is_empty() {
            panel = panel.child(
                Text::new(TextRole::Meta, self.labels.model_unset.clone())
                    .theme(self.theme),
            );
        }
        for (index, model) in models.iter().enumerate() {
            let value = model.clone();
            panel = panel.child(self.model_pick_row(
                SharedString::from(format!("{kind}-pick-{index}")),
                SharedString::from(model.clone()),
                current == model,
                cx,
                move |this, cx| {
                    this.model_menu = None;
                    cx.emit(make(value.clone()));
                    cx.notify();
                },
            ));
        }
        scroll_area(
            SharedString::from(format!("{kind}-model-menu")),
            &self.theme,
        )
        .h(px(240.))
        .child(panel)
    }

    fn aspect_chip(
        &self,
        id: &'static str,
        ratio: &'static str,
        locked: bool,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let label = if ratio == "smart" { "智能" } else { ratio };
        let selected = !locked && self.snapshot.aspect == ratio;
        let (box_w, box_h) = ratio_box(ratio);
        let mut tile = self
            .card(id, label)
            .w(px(52.))
            .h(px(64.))
            .rounded(self.theme.radius_tile())
            .border_1()
            .border_color(self.theme.hairline())
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(4.));
        if !locked {
            tile = tile.on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(VideoAction::SetAspect(ratio.into()));
            }));
        }
        if selected {
            tile = tile.bg(self.theme.soft());
        }
        tile.child(
            div()
                .w(px(box_w))
                .h(px(box_h))
                .rounded(px(2.))
                .border_1()
                .border_color(self.theme.muted()),
        )
        .child(Text::new(TextRole::Caption, label).theme(self.theme))
    }

    fn attach_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        h_flex()
            .gap(px(0.))
            .items_center()
            .child(self.reference_row(cx))
            .child(
                self.card("video-attach", self.labels.bind_ref.clone())
                    .w(px(44.))
                    .h(px(44.))
                    .ml(px(if self.snapshot.references.is_empty() {
                        0.
                    } else {
                        -12.
                    }))
                    .rounded(px(8.))
                    .bg(self.theme.soft())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::PickReference);
                    }))
                    .child(
                        icons::plus()
                            .size(px(16.))
                            .text_color(self.theme.muted()),
                    ),
            )
    }

    fn mention_menu(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut row = h_flex().gap(px(6.)).flex_wrap();
        for index in 0..self.snapshot.references.len() {
            let mention = u32::try_from(index).unwrap_or(0);
            row = row.child(
                filter_chip(
                    SharedString::from(format!("mention-pick-{index}")),
                    format!("@图片{}", index + 1),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.snapshot.mention_open = false;
                        cx.emit(VideoAction::InsertMention(mention));
                    },
                )),
            );
        }
        row
    }

    fn reference_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let mut row = h_flex().gap(px(4.)).items_center();
        if self.snapshot.references.is_empty() {
            return row;
        }
        for (index, path) in self.snapshot.references.iter().enumerate() {
            let mention = u32::try_from(index).unwrap_or(0);
            if let Some(image) = self.images.get(path) {
                row = row.child(
                    self.card(
                        ("ref", index),
                        format!("{} {}", self.labels.mention, index + 1),
                    )
                    .ml(px(if index == 0 { 0. } else { -12. }))
                    .rounded(self.theme.radius_tile())
                    .overflow_hidden()
                    .border_1()
                    .border_color(self.theme.hairline())
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(VideoAction::InsertMention(mention));
                    }))
                    .child(fitted_image(image.clone(), 44., 44.))
                    .child(
                        div().absolute().top(px(0.)).right(px(0.)).child(
                            IconButton::new(
                                SharedString::from(format!(
                                    "ref-remove-{index}"
                                )),
                                self.labels.remove.clone(),
                                icons::x().size(px(10.)),
                            )
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(VideoAction::RemoveReference(
                                        mention,
                                    ));
                                },
                            )),
                        ),
                    ),
                );
            } else {
                row = row.child(
                    filter_chip(
                        SharedString::from(format!("mention-{index}")),
                        format!("@{}", index + 1),
                        false,
                        &self.theme,
                    )
                    .on_click(cx.listener(
                        move |_, _, _, cx| {
                            cx.emit(VideoAction::InsertMention(mention));
                        },
                    )),
                );
            }
        }
        row
    }

    fn home_tabs(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let desk = cx.entity();
        let tv = desk.clone();
        let recent = desk;
        v_flex()
            .w_full()
            .gap(px(12.))
            .child(
                SegmentedControl::new("video-home-tabs", &self.theme)
                    .underlined()
                    .option(
                        SegmentedOption::new(
                            "tab-tv",
                            self.labels.tab_tv.clone(),
                        )
                        .selected(self.snapshot.tab == HomeTab::Tv)
                        .on_click(move |_, _, cx| {
                            tv.update(cx, |_, cx| {
                                cx.emit(VideoAction::SetTab(HomeTab::Tv));
                            });
                        }),
                    )
                    .option(
                        SegmentedOption::new(
                            "tab-recent",
                            self.labels.tab_recent.clone(),
                        )
                        .selected(self.snapshot.tab == HomeTab::Recent)
                        .on_click(move |_, _, cx| {
                            recent.update(cx, |_, cx| {
                                cx.emit(VideoAction::SetTab(HomeTab::Recent));
                            });
                        }),
                    ),
            )
            .when(self.snapshot.tab == HomeTab::Tv, |col| {
                col.child(self.channel_row(cx)).child(self.tv_toolbar(cx))
            })
    }

    fn channel_row(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        h_flex()
            .gap(px(4.))
            .flex_wrap()
            .child(self.channel_chip(
                "ch-all",
                self.labels.channel_all.clone(),
                TvChannel::All,
                cx,
            ))
            .child(self.channel_chip(
                "ch-idea",
                self.labels.channel_idea.clone(),
                TvChannel::Idea,
                cx,
            ))
            .child(self.channel_chip(
                "ch-script",
                self.labels.channel_script.clone(),
                TvChannel::Script,
                cx,
            ))
            .child(self.channel_chip(
                "ch-novel",
                self.labels.channel_novel.clone(),
                TvChannel::Novel,
                cx,
            ))
            .child(self.channel_chip(
                "ch-camp",
                self.labels.channel_campaign.clone(),
                TvChannel::Campaign,
                cx,
            ))
            .child(self.channel_chip(
                "ch-mine",
                self.labels.channel_mine.clone(),
                TvChannel::Mine,
                cx,
            ))
    }

    fn tv_toolbar(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        let likes = self.snapshot.tv_sort == "likeCountDesc";
        h_flex()
            .gap(px(8.))
            .flex_wrap()
            .items_center()
            .child(
                TextField::new("video-tv-search", "", self.tv_query.clone())
                    .placeholder(self.labels.search.clone())
                    .quiet()
                    .theme(self.theme),
            )
            .child(
                filter_chip(
                    "tv-sort-latest",
                    self.labels.sort_latest.clone(),
                    !likes,
                    &self.theme,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(VideoAction::SetTvSort("publishedAtDesc".into()));
                })),
            )
            .child(
                filter_chip(
                    "tv-sort-likes",
                    self.labels.sort_hot.clone(),
                    likes,
                    &self.theme,
                )
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(VideoAction::SetTvSort("likeCountDesc".into()));
                })),
            )
            .when(self.snapshot.channel == TvChannel::Campaign, |row| {
                row.child(
                    filter_chip(
                        "camp-live",
                        self.labels.campaign_live.clone(),
                        !self.snapshot.campaign_ended,
                        &self.theme,
                    )
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(VideoAction::SetCampaignEnded(false));
                        },
                    )),
                )
                .child(
                    filter_chip(
                        "camp-ended",
                        self.labels.campaign_ended.clone(),
                        self.snapshot.campaign_ended,
                        &self.theme,
                    )
                    .on_click(cx.listener(
                        |_, _, _, cx| {
                            cx.emit(VideoAction::SetCampaignEnded(true));
                        },
                    )),
                )
            })
            .child(
                Button::new("tv-search-go", self.labels.search.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let query = this.tv_query_text(cx);
                        cx.emit(VideoAction::SetTvQuery(query));
                    })),
            )
            .child(
                Button::new("tv-more", self.labels.load_more.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::LoadMoreTv);
                    })),
            )
            .when(
                self.snapshot.channel == TvChannel::Mine
                    && !self.snapshot.signed_in,
                |row| {
                    row.child(
                        Text::new(
                            TextRole::Meta,
                            self.labels.mine_login.clone(),
                        )
                        .theme(self.theme),
                    )
                },
            )
    }

    fn channel_chip(
        &self,
        id: &'static str,
        label: SharedString,
        channel: TvChannel,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        filter_chip(id, label, self.snapshot.channel == channel, &self.theme)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(VideoAction::SetChannel(channel));
            }))
    }

    fn recent_grid(&self, cx: &Context<'_, Self>) -> impl IntoElement {
        if self.snapshot.recent.is_empty() {
            return self.empty_state(self.labels.recent_empty.clone());
        }
        let query = self.recent_query_text(cx).to_lowercase();
        let mut wrap = v_flex()
            .gap(px(8.))
            .child(
                TextField::new(
                    "video-recent-search",
                    "",
                    self.recent_query.clone(),
                )
                .placeholder(self.labels.recent_search.clone())
                .quiet()
                .theme(self.theme),
            )
            .child(
                Button::new("recent-import", self.labels.import.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|_, _, _, cx| {
                        cx.emit(VideoAction::ImportArchive);
                    })),
            );
        let mut grid = div().flex().flex_row().flex_wrap().gap(px(12.));
        for (index, card) in self.snapshot.recent.iter().enumerate() {
            if !query.is_empty()
                && !card.title.to_lowercase().contains(&query)
                && !card.kind.to_lowercase().contains(&query)
                && !card.status.to_lowercase().contains(&query)
            {
                continue;
            }
            let id = card.id.clone();
            let kind = card.kind.clone();
            let mut tile = self
                .card(("recent", index), card.title.clone())
                .w(px(180.))
                .rounded(self.theme.radius_card())
                .bg(self.theme.card())
                .border_1()
                .border_color(self.theme.hairline())
                .overflow_hidden()
                .on_click(cx.listener(move |_, _, _, cx| {
                    if kind == "clip" {
                        cx.emit(VideoAction::OpenClip(id.clone()));
                    } else {
                        cx.emit(VideoAction::OpenSession(id.clone()));
                    }
                }));
            if let Some(image) = self.images.get(&card.cover) {
                tile = tile.child(
                    div()
                        .w(px(180.))
                        .h(px(240.))
                        .rounded_t(self.theme.radius_card())
                        .overflow_hidden()
                        .child(fitted_image(image.clone(), 180., 240.)),
                );
            } else {
                tile = tile.child(
                    div()
                        .w(px(180.))
                        .h(px(240.))
                        .rounded_t(self.theme.radius_card())
                        .bg(self.theme.soft()),
                );
            }
            let delete_id = card.id.clone();
            let delete_kind = card.kind.clone();
            tile = tile.child(
                v_flex()
                    .p(px(8.))
                    .gap(px(2.))
                    .child(
                        Text::new(
                            TextRole::Body,
                            SharedString::from(card.title.clone()),
                        )
                        .theme(self.theme)
                        .truncate(),
                    )
                    .child(
                        Text::new(
                            TextRole::Caption,
                            SharedString::from(localized_status(
                                &card.status,
                                &self.labels,
                            )),
                        )
                        .theme(self.theme),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("recent-del-{index}")),
                            self.labels.delete.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(VideoAction::DeleteRecent(
                                    delete_id.clone(),
                                    delete_kind.clone(),
                                ));
                            },
                        )),
                    ),
            );
            grid = grid.child(tile);
        }
        wrap = wrap.child(grid);
        wrap.into_any_element()
    }

    pub(super) fn empty_state(&self, copy: SharedString) -> gpui::AnyElement {
        div()
            .w_full()
            .p(px(16.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .child(Text::new(TextRole::Meta, copy).theme(self.theme))
            .into_any_element()
    }

    fn banner(&self, copy: SharedString) -> impl IntoElement {
        div()
            .w_full()
            .p(px(12.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .child(Text::new(TextRole::Meta, copy).theme(self.theme))
    }
}

fn localized_status(
    status: &str,
    labels: &crate::model::VideoLabels,
) -> String {
    match status {
        "planning" => labels.status_planning.to_string(),
        "rendering" => labels.status_rendering.to_string(),
        "awaiting_review" | "awaitingReview" => {
            labels.status_review.to_string()
        }
        "succeeded" => labels.status_succeeded.to_string(),
        "failed" => labels.status_failed.to_string(),
        "interrupted" => labels.status_interrupted.to_string(),
        "cancelled" | "canceled" => labels.status_cancelled.to_string(),
        "queued" | "submitting" => labels.status_queued.to_string(),
        "running" => labels.status_running.to_string(),
        "idle" => labels.status_idle.to_string(),
        other => other.to_string(),
    }
}

fn duration_ticks(model: &str) -> Vec<u32> {
    let (min, max) = duration_window(model);
    [2_u32, 4, 5, 6, 8, 10, 12, 15, 20, 25, 30]
        .into_iter()
        .filter(|tick| *tick >= min && *tick <= max)
        .collect()
}

fn duration_window(model: &str) -> (u32, u32) {
    let key = model_blob(model);
    if is_wan3(&key) {
        (2, 30)
    } else if is_minimax_h3(&key) {
        (4, 15)
    } else if key.contains("seedance") {
        (5, 15)
    } else {
        (4, 15)
    }
}

fn resolution_choices(
    model: &str,
) -> Vec<(&'static str, &'static str, &'static str)> {
    let key = model_blob(model);
    if is_minimax_h3(&key) {
        vec![("res-768", "768P", "768P"), ("res-2k", "2K", "2K")]
    } else if is_wan3(&key) {
        vec![
            ("res-480", "480P", "480P"),
            ("res-720", "720P", "720P"),
            ("res-1080", "1080P", "1080P"),
        ]
    } else if key.contains("seedance")
        && (key.contains("fast") || key.contains("mini"))
    {
        vec![("res-480", "480p", "480p"), ("res-720", "720p", "720p")]
    } else {
        vec![
            ("res-480", "480p", "480p"),
            ("res-720", "720p", "720p"),
            ("res-1080", "1080p", "1080p"),
        ]
    }
}

fn model_blob(model: &str) -> String {
    model
        .to_ascii_lowercase()
        .replace(['_', '.', ' ', '/'], "-")
}

fn is_minimax_h3(blob: &str) -> bool {
    blob.contains("minimax-h3")
        || blob.contains("minimaxh3")
        || (blob.contains("minimax") && blob.contains("h3"))
}

fn is_wan3(blob: &str) -> bool {
    blob.contains("wan3") || blob.contains("wan-3-0")
}

fn ratio_box(ratio: &str) -> (f32, f32) {
    match ratio {
        "21:9" => (28., 12.),
        "16:9" => (26., 15.),
        "1:1" | "smart" => (18., 18.),
        "3:4" => (16., 22.),
        "9:16" => (15., 26.),
        _ => (22., 16.),
    }
}
