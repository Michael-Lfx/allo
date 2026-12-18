//! The studio view. Buttons emit [`StudioAction`]; the host performs them.

use std::path::PathBuf;
use std::sync::Arc;

use flowy_manuscript::{ManuscriptEditor, ManuscriptLabels};
use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, EmptyState, Notice, ObjectCard, PanelCard, PillTone,
    ResolvedTheme, SegmentedControl, SegmentedOption, SelectField, StatusPill,
    Text, TextField, TextRole, Title, TitleLevel, UiContext, filter_chip,
    h_divider, menu, menu_item_with_icon, popover, scroll_area,
};
use gpui::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, RenderImage, Rgba, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, px,
};
use gpui_kit::base::input::InputState;

use crate::decode::decode_image;
use crate::model::{
    AssetCard, ImageCache, ModelChoice, SegmentCard, StudioAction,
    StudioLabels, StudioPlace, StudioSnapshot, StudioStep,
};

pub const STUDIO_MODEL_MENU: &str = "studio-model-menu";

pub struct StudioDesk {
    snapshot: StudioSnapshot,
    labels: StudioLabels,
    theme: ResolvedTheme,
    focus: FocusHandle,
    title: Entity<InputState>,
    path_field: Entity<InputState>,
    editor: Option<Entity<ManuscriptEditor>>,
    editor_generation: u64,
    images: Vec<ImageCache>,
    selected_segment: Option<String>,
    batch_ready: bool,
    tasks_open: bool,
    open_model_menu: Option<OpenModelMenu>,
    ui: UiContext,
}

impl std::fmt::Debug for StudioDesk {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("StudioDesk")
            .field("place", &self.snapshot.place)
            .field("step", &self.snapshot.step)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<StudioAction> for StudioDesk {}

impl StudioDesk {
    pub fn new(
        labels: StudioLabels,
        theme: ResolvedTheme,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let title = cx.new(|cx| InputState::new(window, cx));
        let path_field = cx.new(|cx| InputState::new(window, cx));
        Self {
            snapshot: StudioSnapshot::default(),
            labels,
            theme,
            focus,
            title,
            path_field,
            editor: None,
            editor_generation: 0,
            images: Vec::new(),
            selected_segment: None,
            batch_ready: false,
            tasks_open: false,
            open_model_menu: None,
            ui,
        }
    }

    pub fn set_ui(&mut self, ui: UiContext) {
        self.ui = ui;
    }

    #[must_use]
    pub const fn model_menu_open(&self) -> bool {
        self.open_model_menu.is_some()
    }

    pub const fn close_model_menu(&mut self) {
        self.open_model_menu = None;
    }

    pub fn set_labels(&mut self, labels: StudioLabels) {
        self.labels = labels;
    }

    pub const fn set_theme(&mut self, theme: ResolvedTheme) {
        self.theme = theme;
    }

    pub fn set_snapshot(
        &mut self,
        snapshot: StudioSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let generation = snapshot.script_generation;
        let script = snapshot.script.clone();
        let root = snapshot.opus_root.clone();
        self.snapshot = snapshot;
        if self.snapshot.place != StudioPlace::Episode {
            self.open_model_menu = None;
        }
        if self.editor_generation != generation {
            self.editor_generation = generation;
            let labels = ManuscriptLabels {
                reading: self.labels.script.to_string(),
                editing: self.labels.script.to_string(),
                outline: self.labels.episodes.to_string(),
                conflict: self.labels.credits_low.to_string(),
                adopt: self.labels.save.to_string(),
                keep: self.labels.cancel.to_string(),
            };
            self.editor = Some(cx.new(|cx| {
                ManuscriptEditor::new(
                    script,
                    Vec::new(),
                    labels,
                    self.theme,
                    window,
                    cx,
                )
            }));
        }
        self.images = load_images(&root, &self.snapshot);
        cx.notify();
    }

    pub fn title_text(&self, cx: &App) -> String {
        self.title.read(cx).value().to_string()
    }

    pub fn path_text(&self, cx: &App) -> String {
        self.path_field.read(cx).value().to_string()
    }

    pub fn script_request(
        &self,
        cx: &App,
    ) -> Option<flowy_manuscript::SaveRequest> {
        self.editor
            .as_ref()
            .map(|editor| editor.read(cx).save_request())
    }

    pub fn confirm_script(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, ManuscriptEditor::confirm_saved);
        }
    }
}

impl Render for StudioDesk {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let theme = self.theme;
        let body = match self.snapshot.place {
            StudioPlace::Shelf => self.shelf(cx),
            StudioPlace::Project => self.project(cx),
            StudioPlace::Episode => self.episode(cx),
        };
        let menu = self.model_popover(window, cx);
        v_flex()
            .id("creation-studio")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.canvas())
            .text_color(theme.ink())
            .font(flowy_ui::ui_font())
            .child(body)
            .children(menu)
    }
}

impl StudioDesk {
    fn shelf(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        scroll_area("studio-shelf", &self.theme)
            .size_full()
            .child(
                v_flex().w_full().items_center().child(
                    v_flex()
                        .w_full()
                        .max_w(px(880.))
                        .p(flowy_ui::PAGE_INSET)
                        .gap(px(24.))
                        .child(self.shelf_header())
                        .child(self.create_panel(cx))
                        .child(self.project_list(cx)),
                ),
            )
            .into_any_element()
    }

    fn shelf_header(&self) -> Div {
        v_flex()
            .w_full()
            .gap(px(8.))
            .child(
                Title::new(TitleLevel::Page, self.labels.lead.clone())
                    .id("studio-shelf-title")
                    .theme(self.theme),
            )
            .child(
                self.guide(
                    self.labels.guide_shelf.clone(),
                    "studio-guide-shelf",
                ),
            )
    }

    fn create_panel(&self, cx: &Context<'_, Self>) -> PanelCard {
        PanelCard::new(self.labels.new_project.clone())
            .id("studio-create-panel")
            .theme(self.theme)
            .child(self.field_block(
                self.labels.title_hint.clone(),
                "studio-new-title",
                self.title.clone(),
            ))
            .child(
                h_flex()
                    .w_full()
                    .gap(px(24.))
                    .items_start()
                    .flex_wrap()
                    .child(self.choice_block(
                        self.labels.aspect.clone(),
                        "studio-aspect-label",
                        self.aspect_control(cx),
                    ))
                    .child(self.choice_block(
                        self.labels.style.clone(),
                        "studio-style-label",
                        self.style_control(cx),
                    )),
            )
            .child(self.action_button(
                "studio-new-project",
                self.labels.new_project.clone(),
                true,
                cx,
                StudioAction::NewProject,
            ))
    }

    fn project_list(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.projects.is_empty() {
            return v_flex()
                .w_full()
                .items_center()
                .py(px(32.))
                .child(
                    EmptyState::new(
                        self.labels.empty_title.clone(),
                        self.labels.empty_body.clone(),
                    )
                    .theme(self.theme),
                )
                .into_any_element();
        }
        let mut list = v_flex().w_full().gap(px(12.));
        for project in &self.snapshot.projects {
            let id = project.id.to_string();
            let description = format!(
                "{} · {} · {} {}",
                project.aspect,
                self.style_label(&project.style),
                self.labels.episodes,
                project.episodes,
            );
            list = list.child(
                ObjectCard::new(project.title.clone())
                    .id(SharedString::from(format!("project-{id}")))
                    .description(description)
                    .theme(self.theme)
                    .trailing(self.pill(
                        self.status_label(&project.status),
                        Self::status_tone(&project.status),
                    ))
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::OpenProject(id.clone()));
                        },
                    )),
            );
        }
        list.into_any_element()
    }

    fn project(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .size_full()
            .child(centered(self.project_header(cx)))
            .child(h_divider().theme(self.theme))
            .child(
                scroll_area("studio-project", &self.theme)
                    .flex_1()
                    .min_h(px(0.))
                    .child(centered(self.project_body(cx))),
            )
            .into_any_element()
    }

    fn project_header(&self, cx: &Context<'_, Self>) -> Div {
        v_flex()
            .w_full()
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
                        v_flex().flex_fill().gap(px(2.)).child(
                            Title::new(
                                TitleLevel::Section,
                                self.snapshot.title.clone(),
                            )
                            .id("studio-project-title")
                            .truncate()
                            .theme(self.theme),
                        ),
                    )
                    .child(self.status_control(cx)),
            )
            .child(self.scope_control(cx))
    }

    fn project_body(&self, cx: &Context<'_, Self>) -> Div {
        let mut body = v_flex().w_full().p(flowy_ui::PAGE_INSET).gap(px(16.));
        if self.snapshot.library {
            body = body.child(self.library_body(cx));
        } else {
            body = body.child(self.episode_list(cx));
        }
        body
    }

    fn episode_list(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut column =
            v_flex().w_full().gap(px(12.)).child(self.action_button(
                "studio-new-episode",
                self.labels.new_episode.clone(),
                true,
                cx,
                StudioAction::OpenEpisode(String::new()),
            ));
        if self.snapshot.episodes.is_empty() {
            column = column.child(
                v_flex().w_full().items_center().py(px(24.)).child(
                    EmptyState::new(
                        self.labels.episodes.clone(),
                        self.labels.guide_script.clone(),
                    )
                    .theme(self.theme),
                ),
            );
            return column.into_any_element();
        }
        for episode in &self.snapshot.episodes {
            let id = episode.id.to_string();
            let mut card = ObjectCard::new(episode.title.clone())
                .id(SharedString::from(format!("episode-{id}")))
                .theme(self.theme)
                .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::OpenEpisode(id.clone()));
                }));
            if let Some(detail) = readable_detail(&episode.detail) {
                card = card.description(detail);
            }
            column = column.child(card);
        }
        column.into_any_element()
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
        v_flex()
            .w_full()
            .gap(px(16.))
            .child(self.guide(
                self.labels.guide_assets.clone(),
                "studio-guide-library",
            ))
            .child(self.asset_board(cx))
            .into_any_element()
    }

    fn episode(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut page = v_flex()
            .size_full()
            .child(self.episode_header(cx))
            .child(h_divider().theme(self.theme))
            .child(
                scroll_area("studio-episode", &self.theme)
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.episode_body(cx)),
            );
        if !self.snapshot.tasks.is_empty() {
            page = page.child(self.task_dock(cx));
        }
        page.into_any_element()
    }

    fn episode_header(&self, cx: &Context<'_, Self>) -> Div {
        v_flex()
            .w_full()
            .px(flowy_ui::PAGE_INSET)
            .pt(px(16.))
            .pb(px(12.))
            .gap(px(12.))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(12.))
                    .child(self.back_button(cx))
                    .child(
                        v_flex()
                            .flex_fill()
                            .gap(px(2.))
                            .child(
                                Title::new(
                                    TitleLevel::Section,
                                    self.snapshot.title.clone(),
                                )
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
                        v_flex()
                            .items_end()
                            .gap(px(4.))
                            .child(
                                Text::new(
                                    TextRole::Caption,
                                    self.account_line(),
                                )
                                .id("studio-balance")
                                .theme(self.theme),
                            )
                            .child(
                                self.action_button(
                                    "studio-refresh",
                                    self.labels.refresh.clone(),
                                    false,
                                    cx,
                                    StudioAction::RefreshAccount,
                                )
                                .ghost()
                                .size(ControlSize::Small),
                            ),
                    ),
            )
            .child(self.step_control(cx))
            .child(self.model_bar(cx))
    }

    fn model_bar(&self, cx: &Context<'_, Self>) -> Div {
        h_flex()
            .w_full()
            .gap(px(12.))
            .items_end()
            .flex_wrap()
            .child(self.model_field(OpenModelMenu::Image, cx))
            .child(self.model_field(OpenModelMenu::Video, cx))
    }

    fn model_popover(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let menu_kind = self.open_model_menu?;
        let account = &self.snapshot.account;
        let (caption, choices, selected) = match menu_kind {
            OpenModelMenu::Image => (
                self.labels.image_model.clone(),
                account.image_choices.as_slice(),
                account.image_model.as_ref(),
            ),
            OpenModelMenu::Video => (
                self.labels.video_model.clone(),
                account.video_choices.as_slice(),
                account.video_model.as_ref(),
            ),
        };
        let mut panel =
            menu(STUDIO_MODEL_MENU, caption, &self.theme, &self.ui, cx)
                .w(px(320.));
        for (index, choice) in choices.iter().enumerate() {
            let id = choice.id.to_string();
            let current = choice.id.as_ref() == selected;
            let label = if current {
                format!("✓ {}", choice_name(choice))
            } else {
                choice_name(choice)
            };
            panel = panel.child(
                menu_item_with_icon(
                    SharedString::from(format!(
                        "studio-{}-model-option-{index}",
                        menu_kind.key()
                    )),
                    label,
                    model_mark(self.theme, &choice.name, &choice.id),
                    false,
                    &self.theme,
                    cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_model_menu = None;
                        if menu_kind == OpenModelMenu::Image {
                            cx.emit(StudioAction::PickImageModel(id.clone()));
                        } else {
                            cx.emit(StudioAction::PickVideoModel(id.clone()));
                        }
                        cx.emit(StudioAction::ModelMenuChanged);
                    }),
                )
                .w_full(),
            );
        }
        Some(popover(
            STUDIO_MODEL_MENU,
            SharedString::from(format!(
                "studio-{}-model-anchor",
                menu_kind.key()
            )),
            panel,
            &self.ui,
            window,
            cx,
            false,
        ))
    }

    fn model_field(&self, menu: OpenModelMenu, cx: &Context<'_, Self>) -> Div {
        let account = &self.snapshot.account;
        let (caption, choices, selected) = match menu {
            OpenModelMenu::Image => (
                self.labels.image_model.clone(),
                account.image_choices.as_slice(),
                &account.image_model,
            ),
            OpenModelMenu::Video => (
                self.labels.video_model.clone(),
                account.video_choices.as_slice(),
                &account.video_model,
            ),
        };
        let open = self.open_model_menu == Some(menu);
        let empty = choices.is_empty();
        let current = choices.iter().find(|choice| choice.id == *selected);
        let value = if let Some(choice) = current {
            choice_name(choice).into()
        } else if empty {
            if self.snapshot.account.signed_in {
                self.labels.model_empty.clone()
            } else {
                self.labels.sign_in.clone()
            }
        } else {
            self.labels.model_pick.clone()
        };
        let mark_name = current.map(|choice| choice.name.clone());
        let mark_id = current.map(|choice| choice.id.clone());
        v_flex()
            .min_w(px(240.))
            .flex_1()
            .gap(px(6.))
            .child(
                Text::new(TextRole::Caption, caption.clone())
                    .id(SharedString::from(format!(
                        "studio-{}-model-label",
                        menu.key()
                    )))
                    .theme(self.theme),
            )
            .child(
                SelectField::new(
                    SharedString::from(format!("studio-{}-model", menu.key())),
                    caption,
                    value,
                )
                .leading(model_mark(
                    self.theme,
                    mark_name.as_deref().unwrap_or(""),
                    mark_id.as_deref().unwrap_or(""),
                ))
                .full_width()
                .size(ControlSize::Small)
                .expanded(open)
                .disabled(empty)
                .theme(self.theme)
                .anchor(
                    SharedString::from(format!(
                        "studio-{}-model-anchor",
                        menu.key()
                    )),
                    &self.ui,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        let empty = match menu {
                            OpenModelMenu::Image => {
                                this.snapshot.account.image_choices.is_empty()
                            }
                            OpenModelMenu::Video => {
                                this.snapshot.account.video_choices.is_empty()
                            }
                        };
                        if empty {
                            return;
                        }
                        this.open_model_menu =
                            if this.open_model_menu == Some(menu) {
                                None
                            } else {
                                Some(menu)
                            };
                        cx.emit(StudioAction::ModelMenuChanged);
                        cx.notify();
                    },
                )),
            )
    }

    fn episode_body(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut body = v_flex().w_full().p(flowy_ui::PAGE_INSET).gap(px(16.));
        if !self.snapshot.notice.is_empty() {
            body = body.child(
                Notice::new("studio-notice", self.snapshot.notice.clone())
                    .bordered()
                    .theme(self.theme),
            );
        }
        body = body.child(match self.snapshot.step {
            StudioStep::Script => self.script_step(cx),
            StudioStep::Assets => self.asset_step(cx),
            StudioStep::Video => self.video_step(cx),
            StudioStep::Export => self.export_step(cx),
        });
        body.into_any_element()
    }

    fn script_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut column =
            v_flex()
                .w_full()
                .gap(px(16.))
                .child(self.guide(
                    self.labels.guide_script.clone(),
                    "studio-guide-script",
                ))
                .child(
                    h_flex()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(self.action_button(
                            "studio-save",
                            self.labels.save.clone(),
                            true,
                            cx,
                            StudioAction::SaveScript,
                        ))
                        .child(self.action_button(
                            "studio-rewrite",
                            self.labels.talk.clone(),
                            false,
                            cx,
                            StudioAction::Rewrite,
                        )),
                );
        if self.snapshot.script.trim().is_empty() {
            column = column.child(
                Notice::new("studio-no-script", self.labels.no_script.clone())
                    .bordered()
                    .theme(self.theme),
            );
        }
        if let Some(editor) = &self.editor {
            column = column.child(editor.clone());
        }
        column.into_any_element()
    }

    fn asset_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut column =
            v_flex().w_full().gap(px(16.)).child(self.action_button(
                "studio-extract",
                self.labels.extract.clone(),
                true,
                cx,
                StudioAction::Extract,
            ));
        if self.snapshot.script.trim().is_empty() {
            column = column.child(
                Notice::new(
                    "studio-assets-script",
                    self.labels.no_script.clone(),
                )
                .bordered()
                .theme(self.theme),
            );
        }
        if self.snapshot.assets.is_empty() {
            column = column.child(
                v_flex().w_full().items_center().py(px(12.)).child(
                    EmptyState::new(
                        self.labels.assets.clone(),
                        self.labels.guide_assets.clone(),
                    )
                    .theme(self.theme),
                ),
            );
        } else {
            column = column
                .child(self.guide(
                    self.labels.guide_assets.clone(),
                    "studio-guide-assets",
                ))
                .child(self.asset_board(cx));
        }
        column.into_any_element()
    }

    fn asset_board(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut grid = h_flex().w_full().flex_wrap().gap(px(12.)).items_start();
        for asset in &self.snapshot.assets {
            grid = grid.child(self.asset_tile(asset, cx));
        }
        v_flex()
            .w_full()
            .gap(px(16.))
            .child(self.surface().w_full().child(self.field_block(
                self.labels.path_hint.clone(),
                "studio-upload-path",
                self.path_field.clone(),
            )))
            .child(grid)
            .into_any_element()
    }

    fn asset_tile(&self, asset: &AssetCard, cx: &Context<'_, Self>) -> Div {
        let id = asset.id.to_string();
        let upload_id = id.clone();
        let kind = self.kind_label(&asset.kind);
        self.tile()
            .child(self.asset_preview(asset, &kind, &id))
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        Text::new(TextRole::Body, asset.name.clone())
                            .id(SharedString::from(format!("asset-name-{id}")))
                            .theme(self.theme)
                            .truncate(),
                    )
                    .child(self.pill(kind, PillTone::Neutral))
                    .child({
                        let (label, tone) = self.state_view(&asset.state);
                        self.pill(label, tone)
                    }),
            )
            .child(
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        Button::new(
                            SharedString::from(format!("gen-{id}")),
                            self.labels.generate_image.clone(),
                        )
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::GenerateImage(
                                    id.clone(),
                                ));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("up-{upload_id}")),
                            self.labels.upload.clone(),
                        )
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::UploadImage(
                                    upload_id.clone(),
                                ));
                            },
                        )),
                    ),
            )
    }

    fn asset_preview(&self, asset: &AssetCard, kind: &str, id: &str) -> Div {
        if let Some(rel) = asset.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            return self.framed(image);
        }
        h_flex()
            .w_full()
            .h(px(135.))
            .rounded(self.theme.radius_card())
            .bg(self.theme.soft())
            .justify_center()
            .child(
                Text::new(TextRole::Caption, kind.to_string())
                    .id(SharedString::from(format!("asset-kind-{id}")))
                    .theme(self.theme),
            )
    }

    fn video_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let segments = self.snapshot.segments.clone();
        if segments.is_empty() {
            return v_flex()
                .w_full()
                .gap(px(16.))
                .child(self.action_button(
                    "studio-break",
                    self.labels.split.clone(),
                    true,
                    cx,
                    StudioAction::BreakStoryboard,
                ))
                .child(
                    v_flex().w_full().items_center().py(px(12.)).child(
                        EmptyState::new(
                            self.labels.video.clone(),
                            self.labels.guide_video.clone(),
                        )
                        .theme(self.theme),
                    ),
                )
                .into_any_element();
        }
        let selected_id = self
            .selected_segment
            .clone()
            .filter(|id| {
                segments.iter().any(|segment| segment.id.as_ref() == id)
            })
            .or_else(|| segments.first().map(|segment| segment.id.to_string()));
        let selected = segments
            .iter()
            .find(|segment| Some(segment.id.as_ref()) == selected_id.as_deref())
            .cloned();
        let mut column =
            v_flex()
                .w_full()
                .gap(px(16.))
                .child(self.guide(
                    self.labels.guide_video.clone(),
                    "studio-guide-video",
                ))
                .child(self.video_toolbar(&segments, cx));
        if self.snapshot.script.trim().is_empty() {
            column = column.child(
                Notice::new(
                    "studio-video-script",
                    self.labels.no_script.clone(),
                )
                .bordered()
                .theme(self.theme),
            );
        }
        column
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .items_stretch()
                    .flex_wrap()
                    .child(self.shot_list(
                        &segments,
                        selected_id.as_deref(),
                        cx,
                    ))
                    .child(self.shot_script(selected.as_ref(), cx))
                    .child(self.shot_monitor(selected.as_ref(), cx)),
            )
            .into_any_element()
    }

    fn video_toolbar(
        &self,
        segments: &[SegmentCard],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let mut row =
            h_flex().gap(px(8.)).flex_wrap().child(self.action_button(
                "studio-break",
                self.labels.split.clone(),
                false,
                cx,
                StudioAction::BreakStoryboard,
            ));
        if !self.batch_ready {
            row = row.child(
                Button::new("studio-batch", self.labels.batch.clone())
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.batch_ready = true;
                        cx.notify();
                    })),
            );
        }
        let mut bar = v_flex().w_full().gap(px(12.)).child(row);
        if self.batch_ready {
            bar = bar.child(self.batch_notice(segments, cx));
        }
        bar.into_any_element()
    }

    fn batch_notice(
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
            "{} {} · {seconds}s · {} · {} · {} {balance}",
            segments.len(),
            self.labels.video,
            self.snapshot.aspect,
            self.snapshot.account.video_model,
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
                        .primary()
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

    fn shot_list(
        &self,
        segments: &[SegmentCard],
        selected_id: Option<&str>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut list = self.surface().w(px(248.)).flex_none().child(
            Text::new(
                TextRole::Caption,
                format!("{} · {}", segments.len(), self.labels.video),
            )
            .id("studio-shot-count")
            .theme(self.theme),
        );
        for segment in segments {
            let id = segment.id.to_string();
            let shot = id.clone();
            let (state, tone) = self.state_view(&segment.state);
            let mut title = short_title(&segment.title);
            if segment.join.as_ref() == "continue" {
                title = format!("{} {title}", self.labels.continue_shot);
            }
            list = list.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        filter_chip(
                            SharedString::from(format!("shot-{id}")),
                            title,
                            selected_id == Some(segment.id.as_ref()),
                            &self.theme,
                        )
                        .on_click(cx.listener(
                            move |this, _: &ClickEvent, _, cx| {
                                this.selected_segment = Some(shot.clone());
                                cx.notify();
                            },
                        )),
                    )
                    .child(self.pill(state, tone)),
            );
        }
        list
    }

    fn shot_script(
        &self,
        segment: Option<&SegmentCard>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(segment) = segment else {
            return self.surface().flex_1().min_w(px(240.));
        };
        let id = segment.id.to_string();
        let mut mentions = h_flex().flex_wrap().gap(px(6.));
        for name in &segment.mentions {
            let segment_id = id.clone();
            let mention = name.to_string();
            mentions = mentions.child(
                Button::new(
                    SharedString::from(format!(
                        "mention-{segment_id}-{mention}"
                    )),
                    name.clone(),
                )
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::InsertMention(format!(
                            "{segment_id}|{mention}"
                        )));
                    },
                )),
            );
        }
        let mut column = self
            .surface()
            .flex_1()
            .min_w(px(240.))
            .child(
                Title::new(TitleLevel::Section, segment.title.clone())
                    .id(SharedString::from(format!("shot-title-{id}")))
                    .theme(self.theme),
            )
            .child(
                div()
                    .w_full()
                    .p(px(12.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft())
                    .child(
                        Text::new(TextRole::Body, segment.prompt.clone())
                            .id(SharedString::from(format!("shot-prompt-{id}")))
                            .theme(self.theme)
                            .whitespace_normal(),
                    ),
            );
        if !segment.mentions.is_empty() {
            column = column
                .child(
                    Text::new(TextRole::Caption, self.labels.mention.clone())
                        .id(SharedString::from(format!(
                            "shot-mention-label-{id}"
                        )))
                        .theme(self.theme),
                )
                .child(mentions);
        }
        column
    }

    fn shot_monitor(
        &self,
        segment: Option<&SegmentCard>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(segment) = segment else {
            return self.surface().w(px(300.)).flex_none();
        };
        let id = segment.id.to_string();
        let (state, tone) = self.state_view(&segment.state);
        let mut column = self.surface().w(px(300.)).flex_none().child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    Text::new(
                        TextRole::Caption,
                        format!(
                            "{} {}",
                            self.labels.duration, segment.duration
                        ),
                    )
                    .id(SharedString::from(format!("shot-duration-{id}")))
                    .theme(self.theme),
                )
                .child(self.pill(state, tone)),
        );
        if let Some(image) = segment.takes.iter().find_map(|take| {
            take.poster_rel.as_deref().and_then(|rel| self.cached(rel))
        }) {
            column = column.child(self.framed(image));
        }
        for (index, take) in segment.takes.iter().enumerate() {
            column = column.child(self.take_row(take, index, cx));
        }
        let primary = !self.batch_ready;
        let mut generate = Button::new(
            SharedString::from(format!("video-{id}")),
            self.labels.generate_video.clone(),
        )
        .size(ControlSize::Small)
        .theme(self.theme)
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::GenerateVideo(id.clone()));
        }));
        if primary {
            generate = generate.primary();
        }
        column.child(generate)
    }

    fn take_row(
        &self,
        take: &crate::model::TakeCard,
        index: usize,
        cx: &Context<'_, Self>,
    ) -> Div {
        let take_id = take.id.to_string();
        let media = take.media_rel.clone();
        let number = index.saturating_add(1);
        let mut actions = h_flex().gap(px(6.)).flex_none();
        if !take.primary {
            let adopt_id = take_id.clone();
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("take-{take_id}")),
                    self.labels.adopt.clone(),
                )
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::AdoptTake(adopt_id.clone()));
                    },
                )),
            );
        }
        actions = actions.child(
            Button::new(
                SharedString::from(format!("play-{take_id}")),
                self.labels.play.clone(),
            )
            .ghost()
            .size(ControlSize::Small)
            .theme(self.theme)
            .on_click(cx.listener(
                move |_this, _: &ClickEvent, _, cx| {
                    cx.emit(StudioAction::Play(media.clone()));
                },
            )),
        );
        let mark = if take.primary {
            self.pill(self.labels.primary.clone(), PillTone::Success)
                .into_any_element()
        } else {
            Text::new(TextRole::Caption, number.to_string())
                .id(SharedString::from(format!("take-index-{take_id}")))
                .theme(self.theme)
                .into_any_element()
        };
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(mark)
            .child(actions)
    }

    fn export_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .w_full()
            .gap(px(16.))
            .child(
                self.guide(
                    self.labels.guide_export.clone(),
                    "studio-guide-export",
                ),
            )
            .child(
                self.surface().w_full().child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .flex_wrap()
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
                        .child(self.action_button(
                            "studio-export",
                            self.labels.export_run.clone(),
                            true,
                            cx,
                            StudioAction::Export,
                        )),
                ),
            )
            .child(self.film_list(cx))
            .into_any_element()
    }

    fn film_list(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.films.is_empty() {
            return div().into_any_element();
        }
        let mut card = self.surface().w_full();
        for (index, film) in self.snapshot.films.iter().enumerate() {
            if index > 0 {
                card = card.child(h_divider().theme(self.theme));
            }
            let (label, tone) = self.job_view(&film.status);
            let rel = film.rel.to_string();
            let subtitles = format!("成片/{}-subs.srt", film.id);
            let mut row = h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .child(
                    Text::new(
                        TextRole::Body,
                        (index.saturating_add(1)).to_string(),
                    )
                    .id(SharedString::from(format!("film-index-{}", film.id)))
                    .theme(self.theme),
                )
                .child(self.pill(label, tone))
                .child(div().flex_1());
            if !rel.is_empty() {
                let film_id = film.id.to_string();
                row = row
                    .child(
                        Button::new(
                            SharedString::from(format!("film-{film_id}")),
                            self.labels.play.clone(),
                        )
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::Play(rel.clone()));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("srt-{film_id}")),
                            "SRT",
                        )
                        .ghost()
                        .size(ControlSize::Small)
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::Play(subtitles.clone()));
                            },
                        )),
                    );
            }
            card = card.child(row);
        }
        card.into_any_element()
    }

    fn task_dock(&self, cx: &Context<'_, Self>) -> Div {
        let attention = self
            .snapshot
            .tasks
            .iter()
            .any(|task| task.can_force || task.can_recover);
        let tone = if attention {
            PillTone::Warning
        } else {
            PillTone::Neutral
        };
        let mut dock = v_flex()
            .w_full()
            .flex_none()
            .bg(self.theme.canvas())
            .child(h_divider().theme(self.theme));
        if self.tasks_open {
            let mut rows = v_flex().w_full().gap(px(8.)).p(px(12.));
            for task in &self.snapshot.tasks {
                rows = rows.child(self.task_row(task, cx));
            }
            dock = dock.child(
                scroll_area("studio-tasks", &self.theme)
                    .max_h_viewport(px(220.))
                    .contain_scroll()
                    .child(rows),
            );
        }
        dock.child(
            h_flex()
                .w_full()
                .items_center()
                .gap(px(8.))
                .px(flowy_ui::PAGE_INSET)
                .py(px(8.))
                .child(self.pill(self.snapshot.tasks.len().to_string(), tone))
                .child(
                    Button::new(
                        "studio-tasks-toggle",
                        format!(
                            "{} {}",
                            self.labels.tasks,
                            self.snapshot.tasks.len()
                        ),
                    )
                    .ghost()
                    .size(ControlSize::Small)
                    .theme(self.theme)
                    .on_click(cx.listener(
                        |this, _: &ClickEvent, _, cx| {
                            this.tasks_open = !this.tasks_open;
                            cx.notify();
                        },
                    )),
                ),
        )
    }

    fn task_row(
        &self,
        task: &crate::model::TaskCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = task.id.to_string();
        let recover = id.clone();
        let force = id.clone();
        let mut actions = h_flex().gap(px(6.)).flex_none();
        if task.can_recover {
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("recover-{recover}")),
                    self.labels.recover.clone(),
                )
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
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("force-{force}")),
                    self.labels.force_new.clone(),
                )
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
            let cancel_id = id.clone();
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("cancel-{cancel_id}")),
                    self.labels.cancel.clone(),
                )
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::Cancel(cancel_id.clone()));
                    },
                )),
            );
        }
        h_flex()
            .w_full()
            .items_start()
            .gap(px(8.))
            .child(
                v_flex()
                    .flex_fill()
                    .gap(px(2.))
                    .child(
                        Text::new(TextRole::Body, self.task_title(&task.label))
                            .id(SharedString::from(format!("task-label-{id}")))
                            .theme(self.theme)
                            .truncate(),
                    )
                    .child(
                        Text::new(
                            TextRole::Caption,
                            self.stage_copy(&task.stage),
                        )
                        .id(SharedString::from(format!("task-stage-{id}")))
                        .theme(self.theme)
                        .whitespace_normal(),
                    ),
            )
            .child(actions)
    }

    fn back_button(&self, cx: &Context<'_, Self>) -> Button {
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

    fn action_button(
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
        button.on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(event.clone());
        }))
    }

    fn field_block(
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

    fn choice_block(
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

    fn guide(&self, text: SharedString, id: &str) -> Div {
        div().max_w(px(640.)).child(
            Text::new(TextRole::Meta, text)
                .id(SharedString::from(id))
                .theme(self.theme)
                .whitespace_normal(),
        )
    }

    fn surface(&self) -> Div {
        v_flex()
            .p(px(12.))
            .gap(px(8.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
    }

    fn tile(&self) -> Div {
        self.surface().w(px(240.)).flex_none()
    }

    fn framed(&self, image: Arc<RenderImage>) -> Div {
        div()
            .w_full()
            .h(px(135.))
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.soft())
            .child(
                gpui::img(image)
                    .w_full()
                    .h(px(135.))
                    .rounded(self.theme.radius_card())
                    .object_fit(gpui::ObjectFit::Contain),
            )
    }

    fn pill(
        &self,
        label: impl Into<SharedString>,
        tone: PillTone,
    ) -> StatusPill {
        StatusPill::new(label)
            .tone(tone)
            .compact()
            .theme(self.theme)
    }

    fn aspect_control(&self, cx: &Context<'_, Self>) -> SegmentedControl {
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

    fn style_control(&self, cx: &Context<'_, Self>) -> SegmentedControl {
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

    fn status_control(&self, cx: &Context<'_, Self>) -> SegmentedControl {
        let current = self.snapshot.status.to_string();
        let options = [
            ("draft", self.labels.status_draft.clone()),
            ("active", self.labels.status_active.clone()),
            ("completed", self.labels.status_completed.clone()),
        ];
        let mut control = SegmentedControl::new("studio-status", &self.theme);
        for (id, label) in options {
            let value = id.to_string();
            control = control.option(
                SegmentedOption::new(
                    SharedString::from(format!("studio-status-{id}")),
                    label,
                )
                .selected(current == id)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::SetStatus(value.clone()));
                    },
                )),
            );
        }
        control
    }

    fn scope_control(&self, cx: &Context<'_, Self>) -> SegmentedControl {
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

    fn step_control(&self, cx: &Context<'_, Self>) -> SegmentedControl {
        let current = self.snapshot.step;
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
        let mut control = SegmentedControl::new("studio-steps", &self.theme);
        for (step, id, label) in steps {
            control = control.option(
                SegmentedOption::new(id, label)
                    .selected(current == step)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::SelectStep(step));
                        },
                    )),
            );
        }
        control
    }

    fn episode_meta(&self) -> String {
        let mut line = format!(
            "{} · {}",
            self.snapshot.aspect,
            self.style_label(&self.snapshot.style)
        );
        let model = self.snapshot.account.video_model.as_ref();
        if !model.is_empty() {
            line.push_str(" · ");
            line.push_str(model);
        }
        line
    }

    fn account_line(&self) -> String {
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

    fn cached(&self, rel: &str) -> Option<Arc<RenderImage>> {
        self.images
            .iter()
            .find(|cached| cached.rel == rel)
            .map(|cached| Arc::clone(&cached.image))
    }

    fn style_label(&self, id: &str) -> String {
        match id {
            "daylight" => self.labels.style_daylight.to_string(),
            "night" => self.labels.style_night.to_string(),
            "ink" | "" => self.labels.style_ink.to_string(),
            other => other.to_string(),
        }
    }

    fn kind_label(&self, id: &str) -> String {
        match id {
            "character" => self.labels.kind_character.to_string(),
            "scene" => self.labels.kind_scene.to_string(),
            "prop" => self.labels.kind_prop.to_string(),
            "other" => self.labels.kind_other.to_string(),
            other => other.to_string(),
        }
    }

    fn status_label(&self, status: &str) -> String {
        match status {
            "active" => self.labels.status_active.to_string(),
            "completed" => self.labels.status_completed.to_string(),
            "draft" | "" => self.labels.status_draft.to_string(),
            other => other.to_string(),
        }
    }

    fn status_tone(status: &str) -> PillTone {
        match status {
            "active" => PillTone::Active,
            "completed" => PillTone::Success,
            _ => PillTone::Neutral,
        }
    }

    fn state_view(&self, code: &str) -> (String, PillTone) {
        match code {
            "submitting" => {
                (self.labels.stage_submit.to_string(), PillTone::Active)
            }
            "polling" | "running" => {
                (self.labels.stage_poll.to_string(), PillTone::Active)
            }
            "downloading" => {
                (self.labels.stage_download.to_string(), PillTone::Active)
            }
            "saving" => (self.labels.stage_save.to_string(), PillTone::Active),
            "ready" | "completed" => {
                (self.labels.state_ready.to_string(), PillTone::Success)
            }
            "failed" => {
                (self.labels.state_failed.to_string(), PillTone::Danger)
            }
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            _ => (self.labels.state_waiting.to_string(), PillTone::Neutral),
        }
    }

    fn job_view(&self, status: &str) -> (String, PillTone) {
        match status {
            "running" => {
                (self.labels.state_running.to_string(), PillTone::Active)
            }
            "completed" => {
                (self.labels.state_ready.to_string(), PillTone::Success)
            }
            "failed" => {
                (self.labels.state_failed.to_string(), PillTone::Danger)
            }
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            other => (other.to_string(), PillTone::Neutral),
        }
    }

    fn task_title(&self, kind: &str) -> String {
        match kind {
            "image" => self.labels.generate_image.to_string(),
            "video" => self.labels.generate_video.to_string(),
            "speech" => self.labels.kind_speech.to_string(),
            other => other.to_string(),
        }
    }

    fn stage_copy(&self, stage: &str) -> String {
        let (label, _) = self.state_view(stage);
        if label == self.labels.state_waiting.as_ref() && stage != "waiting" {
            stage.to_string()
        } else {
            label
        }
    }
}

fn centered(child: impl IntoElement) -> Div {
    v_flex()
        .w_full()
        .items_center()
        .child(v_flex().w_full().max_w(px(880.)).child(child))
}

fn choice_name(choice: &ModelChoice) -> String {
    let name = choice.name.trim();
    let source = if name.is_empty() {
        choice.id.as_ref()
    } else {
        name
    };
    model_label(source, 42)
}

fn model_mark(theme: ResolvedTheme, name: &str, id: &str) -> Div {
    let blob = format!("{name} {id}").to_ascii_lowercase();
    let (fill, ink) = brand_colors(theme, &blob);
    let letter = brand_letter(if name.trim().is_empty() { id } else { name });
    div()
        .size(px(20.))
        .flex_none()
        .rounded(px(6.))
        .bg(fill)
        .text_color(ink)
        .flex()
        .items_center()
        .justify_center()
        .text_size(theme.caption_size())
        .font_weight(FontWeight::MEDIUM)
        .child(letter)
}

fn brand_colors(theme: ResolvedTheme, blob: &str) -> (Rgba, Rgba) {
    if blob.contains("seed") || blob.contains("doubao") || blob.contains("volc")
    {
        (theme.library_image(), theme.ink())
    } else if blob.contains("wan") || blob.contains("qwen") {
        (theme.library_website(), theme.library_on_file())
    } else if blob.contains("minimax") {
        (theme.library_app(), theme.library_on_file())
    } else {
        (theme.library_document(), theme.library_on_file())
    }
}

fn brand_letter(name: &str) -> String {
    name.chars()
        .find(|ch| ch.is_alphanumeric())
        .map_or_else(|| "·".to_string(), |ch| ch.to_uppercase().to_string())
}

fn model_label(model: &str, limit: usize) -> String {
    let trimmed = model.trim();
    let shown = trimmed.rsplit(['/', ':']).next().unwrap_or(trimmed);
    let mut chars = shown.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenModelMenu {
    Image,
    Video,
}

impl OpenModelMenu {
    const fn key(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

fn short_title(title: &str) -> String {
    let mut chars = title.chars();
    let trimmed: String = chars.by_ref().take(10).collect();
    if chars.next().is_some() {
        format!("{trimmed}…")
    } else {
        trimmed
    }
}

fn readable_detail(detail: &str) -> Option<String> {
    if detail.is_empty() || detail.contains(['/', '\\', '.']) {
        None
    } else {
        Some(detail.to_string())
    }
}

fn load_images(root: &str, snapshot: &StudioSnapshot) -> Vec<ImageCache> {
    let mut images = Vec::new();
    let mut rels = Vec::new();
    for asset in &snapshot.assets {
        if let Some(rel) = asset.image_rel.clone() {
            rels.push(rel);
        }
    }
    for segment in &snapshot.segments {
        for take in &segment.takes {
            if let Some(rel) = take.poster_rel.clone() {
                rels.push(rel);
            }
        }
    }
    for rel in rels {
        let path = PathBuf::from(root).join(&rel);
        let Ok(bytes) = flowy_core::fs::read(&path) else {
            continue;
        };
        if let Some(image) = decode_image(&bytes) {
            images.push(ImageCache { rel, image });
        }
    }
    images
}
