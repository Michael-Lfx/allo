//! The studio view. Buttons emit [`StudioAction`]; the host performs them.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_manuscript::{ManuscriptEditor, ManuscriptLabels};
use flowy_ui::prelude::*;
use flowy_ui::{
    Button, ControlSize, EmptyState, InteractiveDiv, ModalShell, ModalSize,
    Notice, ObjectCard, PanelCard, PillTone, ProgressRing, ResolvedTheme,
    SegmentedControl, SegmentedOption, SelectField, StatusPill, Switch, Text,
    TextField, TextRole, Title, TitleLevel, UiContext, anchor_trigger,
    disclosure, filter_chip, h_divider, interactive, loading_status, menu,
    popover, scroll_area,
};
use gpui::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, RenderImage, Rgba, SharedString, StatefulInteractiveElement,
    Styled, StyledImage, Window, div, prelude::FluentBuilder, px,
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
    selected_asset: Option<String>,
    preview_rel: Option<String>,
    open_folds: HashSet<String>,
    closed_folds: HashSet<String>,
    upload_open: bool,
    batch_ready: bool,
    tasks_open: bool,
    prefs_open: bool,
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
            selected_asset: None,
            preview_rel: None,
            open_folds: HashSet::new(),
            closed_folds: HashSet::new(),
            upload_open: false,
            batch_ready: false,
            tasks_open: true,
            prefs_open: false,
            open_model_menu: None,
            ui,
        }
    }

    pub fn set_ui(&mut self, ui: UiContext) {
        self.ui = ui;
    }

    #[must_use]
    pub const fn model_menu_open(&self) -> bool {
        self.prefs_open
    }

    pub const fn close_model_menu(&mut self) {
        self.prefs_open = false;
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
            self.prefs_open = false;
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
        let preview = self.preview_modal(cx);
        v_flex()
            .id("creation-studio")
            .track_focus(&self.focus)
            .size_full()
            .bg(theme.canvas())
            .text_color(theme.ink())
            .font(flowy_ui::ui_font())
            .child(body)
            .children(menu)
            .children(preview)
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
                        self.labels.guide_episodes.clone(),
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
                        h_flex()
                            .items_center()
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
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(self.step_control(cx))
                    .child(self.model_bar(cx)),
            )
    }

    fn model_bar(&self, cx: &Context<'_, Self>) -> Div {
        let summary = SharedString::from(self.prefs_summary());
        let title = SharedString::from(self.prefs_title());
        let open = self.prefs_open;
        let theme = self.theme;
        let icon_ink = if open { theme.ink() } else { theme.muted() };
        let trigger = interactive("studio-prefs", title, &theme)
            .h(px(32.))
            .px(px(12.))
            .rounded(theme.radius_pill())
            .flex()
            .items_center()
            .gap(px(6.))
            .bg(theme.soft())
            .text_color(icon_ink)
            .cursor_pointer()
            .hover(move |style| style.text_color(theme.ink()))
            .child(
                flowy_ui::icons::sliders_horizontal()
                    .size(px(13.))
                    .flex_none()
                    .text_color(icon_ink),
            )
            .child(
                div()
                    .max_w(px(220.))
                    .whitespace_nowrap()
                    .truncate()
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .child(summary),
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.prefs_open = !this.prefs_open;
                if !this.prefs_open {
                    this.open_model_menu = None;
                }
                cx.emit(StudioAction::ModelMenuChanged);
                cx.notify();
            }));
        h_flex().flex_none().items_center().child(anchor_trigger(
            trigger,
            "studio-prefs-anchor",
            &self.ui,
        ))
    }

    fn model_popover(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.prefs_open {
            return None;
        }
        let theme = self.theme;
        let caption = self.labels.prefs_customize.clone();
        let body = scroll_area("studio-prefs-scroll", &theme)
            .a11y_label(caption.clone())
            .w_full()
            .max_h_viewport(px(560.))
            .child(self.prefs_body(cx));
        let panel = menu(STUDIO_MODEL_MENU, caption, &theme, &self.ui, cx)
            .w(px(448.))
            .p_0()
            .gap_0()
            .overflow_hidden()
            .child(body);
        Some(popover(
            STUDIO_MODEL_MENU,
            "studio-prefs-anchor",
            panel,
            &self.ui,
            window,
            cx,
            false,
        ))
    }

    fn prefs_body(&self, cx: &Context<'_, Self>) -> Div {
        let mut body = v_flex()
            .w_full()
            .px(px(16.))
            .pt(px(16.))
            .pb(px(14.))
            .child(self.prefs_header(cx))
            .child(self.media_tabs(cx));
        if self.snapshot.automatic {
            body = body.child(self.auto_hint());
        }
        body.child(self.ratio_section(cx))
            .child(self.model_section(cx))
            .child(self.planning_section(cx))
    }

    fn prefs_summary(&self) -> String {
        if self.snapshot.automatic {
            return self.labels.prefs_auto.to_string();
        }
        let ratio = self.ratio_text();
        if self.image_kind() {
            format!("{ratio} · {}", self.short_model(OpenModelMenu::Image))
        } else {
            format!("{ratio} · {}", self.resolution_label())
        }
    }

    fn prefs_title(&self) -> String {
        if self.snapshot.automatic {
            return self.labels.prefs_auto.to_string();
        }
        let kind = if self.image_kind() {
            self.labels.prefs_image.to_string()
        } else {
            self.labels.prefs_video.to_string()
        };
        let tail = if self.image_kind() {
            self.short_model(OpenModelMenu::Image)
        } else {
            self.resolution_label()
        };
        format!("{kind} · {} · {tail}", self.ratio_text())
    }

    fn image_kind(&self) -> bool {
        self.snapshot.media_kind.as_ref() == "image"
    }

    fn ratio_text(&self) -> String {
        if self.snapshot.smart_aspect {
            self.labels.prefs_smart.to_string()
        } else {
            self.snapshot.aspect.to_string()
        }
    }

    fn resolution_label(&self) -> String {
        self.snapshot.video_resolution.to_string().to_uppercase()
    }

    fn short_model(&self, menu: OpenModelMenu) -> String {
        let (choices, selected) = self.model_rows(menu);
        let Some(choice) = choices
            .iter()
            .find(|choice| choice.id.as_ref() == selected.as_ref())
        else {
            return self.labels.prefs_none.to_string();
        };
        let name = choice_name(choice);
        let mut chars = name.chars();
        let head: String = chars.by_ref().take(12).collect();
        if name.chars().count() > 14 {
            format!("{head}…")
        } else if name.is_empty() {
            self.labels.prefs_none.to_string()
        } else {
            name
        }
    }

    fn prefs_header(&self, cx: &Context<'_, Self>) -> Div {
        let on = self.snapshot.automatic;
        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(self.theme.muted())
                    .child(self.labels.prefs_auto.clone()),
            )
            .child(
                Switch::new(
                    "studio-prefs-auto",
                    self.labels.prefs_auto.clone(),
                    on,
                )
                .theme(self.theme)
                .on_change(cx.listener(
                    |_this, value: &bool, _, cx| {
                        cx.emit(StudioAction::SetAutomatic(*value));
                    },
                )),
            )
    }

    fn media_tabs(&self, cx: &Context<'_, Self>) -> Div {
        let image = self.image_kind();
        h_flex().w_full().mt(px(14.)).child(
            SegmentedControl::new("studio-media-kind", &self.theme)
                .option(
                    SegmentedOption::new(
                        "studio-media-image",
                        self.labels.prefs_image.clone(),
                    )
                    .selected(image)
                    .on_click(cx.listener(
                        |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::PickMediaKind(
                                "image".to_string(),
                            ));
                        },
                    )),
                )
                .option(
                    SegmentedOption::new(
                        "studio-media-video",
                        self.labels.prefs_video.clone(),
                    )
                    .selected(!image)
                    .on_click(cx.listener(
                        |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::PickMediaKind(
                                "video".to_string(),
                            ));
                        },
                    )),
                ),
        )
    }

    fn auto_hint(&self) -> Div {
        div()
            .mt(px(12.))
            .px(px(11.))
            .py(px(9.))
            .rounded(px(10.))
            .bg(self.theme.soft())
            .text_size(self.theme.helper_size())
            .line_height(px(18.))
            .text_color(self.theme.muted())
            .child(self.labels.prefs_hint.clone())
    }

    fn ratio_section(&self, cx: &Context<'_, Self>) -> Div {
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(10.))
                .child(self.prefs_caption(self.labels.prefs_aspect.clone()))
                .child(self.ratio_grid(cx)),
        )
    }

    fn model_section(&self, cx: &Context<'_, Self>) -> Div {
        let image = self.image_kind();
        let menu = if image {
            OpenModelMenu::Image
        } else {
            OpenModelMenu::Video
        };
        let caption = if image {
            self.labels.image_model.clone()
        } else {
            self.labels.prefs_model_resolution.clone()
        };
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(10.))
                .child(h_divider().theme(self.theme))
                .child(self.prefs_caption(caption))
                .child(self.model_stack(menu, cx)),
        )
    }

    fn planning_section(&self, cx: &Context<'_, Self>) -> Div {
        let open = self.open_model_menu == Some(OpenModelMenu::Text);
        self.dim_when_locked(
            v_flex()
                .w_full()
                .mt(px(16.))
                .gap(px(10.))
                .child(h_divider().theme(self.theme))
                .child(self.prefs_caption(self.labels.prefs_planning.clone()))
                .child(self.model_select(OpenModelMenu::Text, cx))
                .when(open, |column| {
                    column.child(self.model_menu_rows(OpenModelMenu::Text, cx))
                }),
        )
    }

    fn prefs_caption(&self, text: SharedString) -> Div {
        div()
            .text_size(self.theme.helper_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(self.theme.muted())
            .child(text)
    }

    fn dim_when_locked(&self, section: Div) -> Div {
        if self.snapshot.automatic {
            section.opacity(0.55)
        } else {
            section
        }
    }

    fn ratio_grid(&self, cx: &Context<'_, Self>) -> Div {
        let smart = !self.snapshot.automatic && self.snapshot.smart_aspect;
        let mut grid = h_flex()
            .w_full()
            .p(px(4.))
            .gap(px(2.))
            .rounded(px(12.))
            .bg(self.theme.soft())
            .child(self.ratio_button(
                RatioButton {
                    id: "studio-ratio-smart".into(),
                    label: self.labels.prefs_smart.clone(),
                    width: 18.0,
                    height: 18.0,
                    active: smart,
                    pick: StudioAction::PickSmartAspect,
                },
                cx,
            ));
        for ratio in PREF_RATIOS {
            let active = !self.snapshot.automatic
                && !self.snapshot.smart_aspect
                && self.snapshot.aspect.as_ref() == ratio;
            let (width, height) = ratio_box(ratio);
            let id = ratio.replace(':', "x");
            grid = grid.child(self.ratio_button(
                RatioButton {
                    id: SharedString::from(format!("studio-ratio-{id}")),
                    label: ratio.into(),
                    width,
                    height,
                    active,
                    pick: StudioAction::PickAspect(ratio.to_string()),
                },
                cx,
            ));
        }
        grid
    }

    fn ratio_button(
        &self,
        button: RatioButton,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let RatioButton {
            id,
            label,
            width,
            height,
            active,
            pick,
        } = button;
        let theme = self.theme;
        let ink = if active { theme.ink() } else { theme.muted() };
        let locked = self.snapshot.automatic;
        interactive(id, label.clone(), &theme)
            .flex_1()
            .min_w_0()
            .h(px(60.))
            .px(px(2.))
            .rounded(px(10.))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .font(flowy_ui::ui_font())
            .text_size(px(10.))
            .text_color(ink)
            .when(active, |button| button.bg(theme.card()))
            .when(!locked, |button| {
                let hover = theme.card();
                button.cursor_pointer().hover(move |style| style.bg(hover))
            })
            .child(frame_icon(width, height, ink))
            .child(
                div()
                    .max_w_full()
                    .whitespace_nowrap()
                    .truncate()
                    .child(label),
            )
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                if this.snapshot.automatic {
                    return;
                }
                cx.emit(pick.clone());
            }))
    }

    fn model_stack(&self, menu: OpenModelMenu, cx: &Context<'_, Self>) -> Div {
        let open = self.open_model_menu == Some(menu);
        v_flex()
            .w_full()
            .gap(px(8.))
            .p(px(8.))
            .rounded(px(12.))
            .bg(self.theme.soft())
            .child(self.model_select(menu, cx))
            .when(open, |stack| stack.child(self.model_menu_rows(menu, cx)))
            .when(menu == OpenModelMenu::Video, |stack| {
                stack.child(self.resolution_row(cx))
            })
    }

    fn model_select(
        &self,
        menu: OpenModelMenu,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let (value, empty) = self.model_value(menu);
        SelectField::new(
            SharedString::from(format!("studio-{}-model", menu.key())),
            self.model_caption(menu),
            value,
        )
        .full_width()
        .size(ControlSize::Small)
        .expanded(self.open_model_menu == Some(menu))
        .disabled(self.snapshot.automatic || empty)
        .theme(self.theme)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot.automatic || this.model_rows(menu).0.is_empty() {
                return;
            }
            this.open_model_menu = if this.open_model_menu == Some(menu) {
                None
            } else {
                Some(menu)
            };
            cx.notify();
        }))
    }

    const fn model_rows(
        &self,
        menu: OpenModelMenu,
    ) -> (&[ModelChoice], &SharedString) {
        let account = &self.snapshot.account;
        match menu {
            OpenModelMenu::Text => {
                (account.text_choices.as_slice(), &account.text_model)
            }
            OpenModelMenu::Image => {
                (account.image_choices.as_slice(), &account.image_model)
            }
            OpenModelMenu::Video => {
                (account.video_choices.as_slice(), &account.video_model)
            }
        }
    }

    fn model_caption(&self, menu: OpenModelMenu) -> SharedString {
        match menu {
            OpenModelMenu::Text => self.labels.prefs_planning.clone(),
            OpenModelMenu::Image => self.labels.image_model.clone(),
            OpenModelMenu::Video => self.labels.video_model.clone(),
        }
    }

    fn model_value(&self, menu: OpenModelMenu) -> (SharedString, bool) {
        let (choices, selected) = self.model_rows(menu);
        let empty = choices.is_empty();
        let value = choices
            .iter()
            .find(|choice| choice.id.as_ref() == selected.as_ref())
            .map_or_else(
                || {
                    if empty {
                        if self.snapshot.account.signed_in {
                            self.labels.model_empty.clone()
                        } else {
                            self.labels.sign_in.clone()
                        }
                    } else {
                        self.labels.model_pick.clone()
                    }
                },
                |choice| choice_name(choice).into(),
            );
        (value, empty)
    }

    fn model_menu_rows(
        &self,
        menu: OpenModelMenu,
        cx: &Context<'_, Self>,
    ) -> Div {
        let (choices, selected) = self.model_rows(menu);
        let theme = self.theme;
        let mut rows = v_flex().w_full().gap(px(2.));
        for (index, choice) in choices.iter().enumerate() {
            let id = choice.id.to_string();
            let locked = choice.locked;
            let current = choice.id.as_ref() == selected.as_ref();
            rows = rows.child(model_option(
                ModelOption {
                    id: SharedString::from(format!(
                        "studio-{}-model-option-{index}",
                        menu.key()
                    )),
                    name: choice_name(choice).into(),
                    detail: choice.detail.clone(),
                    badge: choice.badge.clone(),
                    current,
                    muted: locked,
                },
                theme,
                cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_model_menu = None;
                    if locked && menu != OpenModelMenu::Text {
                        cx.notify();
                        return;
                    }
                    match menu {
                        OpenModelMenu::Text => {
                            cx.emit(StudioAction::PickTextModel(id.clone()));
                        }
                        OpenModelMenu::Image => {
                            cx.emit(StudioAction::PickImageModel(id.clone()));
                        }
                        OpenModelMenu::Video => {
                            cx.emit(StudioAction::PickVideoModel(id.clone()));
                        }
                    }
                }),
            ));
        }
        rows
    }

    fn resolution_row(&self, cx: &Context<'_, Self>) -> Div {
        let current = self.snapshot.video_resolution.to_string();
        let mut row = h_flex().w_full().gap(px(6.)).flex_wrap();
        for choice in &self.snapshot.video_resolutions {
            let value = choice.to_string();
            let active = value == current;
            let label = SharedString::from(value.to_uppercase());
            row = row.child(self.resolution_pill(value, label, active, cx));
        }
        row
    }

    fn resolution_pill(
        &self,
        value: String,
        label: SharedString,
        active: bool,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let locked = self.snapshot.automatic;
        let border = if active {
            theme.status_active().opacity(0.45)
        } else {
            theme.card()
        };
        let fill = if active {
            theme.status_active().opacity(0.1)
        } else {
            theme.card()
        };
        let ink = if active {
            theme.status_active()
        } else {
            theme.muted()
        };
        interactive(
            SharedString::from(format!("studio-resolution-{value}")),
            label.clone(),
            &theme,
        )
        .min_w(px(64.))
        .h(px(32.))
        .px(px(12.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .border_color(border)
        .bg(fill)
        .text_color(ink)
        .font(flowy_ui::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .when(!locked && !active, |pill| {
            let hover = theme.ink();
            let line = theme.control_border();
            pill.cursor_pointer()
                .hover(move |style| style.border_color(line).text_color(hover))
        })
        .when(!locked && active, Styled::cursor_pointer)
        .child(label)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot.automatic
                || this.snapshot.video_resolution.as_ref() == value
            {
                return;
            }
            cx.emit(StudioAction::PickVideoResolution(value.clone()));
        }))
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
                            self.labels.rewrite.clone(),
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
        let empty = self.snapshot.assets.is_empty();
        let mut column =
            v_flex().w_full().gap(px(16.)).child(
                v_flex()
                    .w_full()
                    .gap(px(8.))
                    .child(self.action_button(
                        "studio-extract",
                        self.labels.extract.clone(),
                        empty,
                        cx,
                        StudioAction::Extract,
                    ))
                    .child(self.guide(
                        self.labels.next_cast.clone(),
                        "studio-next-cast",
                    )),
            );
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
        if empty {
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
            column = column.child(self.asset_board(cx));
        }
        column.into_any_element()
    }

    fn asset_board(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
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
        let mut grid = h_flex()
            .flex_1()
            .min_w(px(360.))
            .flex_wrap()
            .gap(px(20.))
            .items_start();
        for asset in &self.snapshot.assets {
            grid = grid.child(self.asset_tile(asset, cx));
        }
        let mut board = h_flex()
            .w_full()
            .items_start()
            .gap(px(28.))
            .flex_wrap()
            .child(grid);
        if let Some(asset) = selected {
            board = board.child(self.asset_inspector(asset, cx));
        }
        board.into_any_element()
    }

    fn asset_tile(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let id = asset.id.to_string();
        let selected = self.selected_asset.as_deref()
            == Some(asset.id.as_ref())
            || (self.selected_asset.is_none()
                && self.snapshot.assets.first().map(|first| first.id.as_ref())
                    == Some(asset.id.as_ref()));
        let (label, _) = self.asset_state_view(asset);
        let kind = self.kind_label(&asset.kind);
        let theme = self.theme;
        let pick = id.clone();
        let line = format!("{kind} · {label}");
        interactive(
            SharedString::from(format!("asset-card-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w(px(176.))
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(8.))
        .cursor_pointer()
        .child(self.asset_media(asset, &kind, &id, selected, cx))
        .child(
            Text::new(TextRole::Body, asset.name.clone())
                .id(SharedString::from(format!("asset-name-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .child(
            Text::new(TextRole::Caption, line)
                .id(SharedString::from(format!("asset-meta-{id}")))
                .theme(self.theme)
                .truncate(),
        )
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.selected_asset = Some(pick.clone());
            cx.notify();
        }))
    }

    fn asset_media(
        &self,
        asset: &AssetCard,
        kind: &str,
        id: &str,
        selected: bool,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let preview = asset.image_rel.clone();
        let busy = is_busy(&asset.state);
        let has_image = asset
            .image_rel
            .as_deref()
            .is_some_and(|rel| self.cached(rel).is_some());
        let mut frame = interactive(
            SharedString::from(format!("asset-media-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w_full()
        .h(px(232.))
        .relative()
        .rounded(theme.modal_radius())
        .overflow_hidden()
        .border_1()
        .border_color(if selected {
            theme.ink()
        } else {
            theme.hairline()
        })
        .bg(theme.soft())
        .flex()
        .items_center()
        .justify_center();
        if let Some(rel) = asset.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(
                gpui::img(image)
                    .w_full()
                    .h(px(232.))
                    .object_fit(gpui::ObjectFit::Cover),
            );
        } else {
            frame = frame.child(
                Text::new(TextRole::Caption, kind.to_string())
                    .id(SharedString::from(format!("asset-kind-{id}")))
                    .theme(self.theme),
            );
        }
        if busy && has_image {
            frame = frame.child(self.media_caption(
                format!("asset-draw-{id}"),
                self.labels.state_drawing.clone(),
            ));
        } else if busy {
            frame = frame.child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .bg(theme.scrim())
                    .child(loading_status(
                        SharedString::from(format!("asset-draw-{id}")),
                        self.labels.state_drawing.clone(),
                        &theme,
                    )),
            );
        }
        frame.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(rel) = preview.clone() {
                this.preview_rel = Some(rel);
                cx.notify();
            }
        }))
    }

    fn inspector_still(
        &self,
        asset: &AssetCard,
        kind: &str,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> InteractiveDiv {
        let theme = self.theme;
        let preview = asset.image_rel.clone();
        let mut frame = interactive(
            SharedString::from(format!("asset-still-{id}")),
            asset.name.clone(),
            &theme,
        )
        .w_full()
        .h(px(300.))
        .relative()
        .rounded(theme.modal_radius())
        .overflow_hidden()
        .bg(theme.soft())
        .flex()
        .items_center()
        .justify_center();
        if let Some(rel) = asset.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(
                gpui::img(image)
                    .w_full()
                    .h(px(300.))
                    .object_fit(gpui::ObjectFit::Cover),
            );
        } else {
            frame = frame.child(
                Text::new(TextRole::Body, kind.to_string())
                    .id(SharedString::from(format!("asset-still-kind-{id}")))
                    .theme(self.theme),
            );
        }
        frame.on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if let Some(rel) = preview.clone() {
                this.preview_rel = Some(rel);
                cx.notify();
            }
        }))
    }

    fn media_caption(&self, id: String, label: SharedString) -> Div {
        h_flex()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .px(px(10.))
            .py(px(8.))
            .bg(self.theme.scrim())
            .child(loading_status(SharedString::from(id), label, &self.theme))
    }

    fn asset_inspector(
        &self,
        asset: &AssetCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = asset.id.to_string();
        let upload_id = id.clone();
        let (label, _) = self.asset_state_view(asset);
        let kind = self.kind_label(&asset.kind);
        let mut card = v_flex()
            .w(px(360.))
            .flex_none()
            .gap(px(16.))
            .child(self.inspector_still(asset, &kind, &id, cx))
            .child(
                v_flex()
                    .w_full()
                    .gap(px(4.))
                    .child(
                        Title::new(TitleLevel::Card, asset.name.clone())
                            .id(SharedString::from(format!(
                                "asset-inspect-title-{id}"
                            )))
                            .theme(self.theme),
                    )
                    .child(
                        Text::new(
                            TextRole::Caption,
                            format!("{kind} · {label}"),
                        )
                        .id(SharedString::from(format!(
                            "asset-inspect-meta-{id}"
                        )))
                        .theme(self.theme),
                    ),
            );
        if is_busy(&asset.state) && asset.image_rel.is_some() {
            card = card.child(
                self.pill(self.labels.prev_picture.clone(), PillTone::Neutral),
            );
        }
        if !asset.appearance.is_empty()
            && !asset.picture_prompt.trim().is_empty()
        {
            card = card.child(
                Text::new(TextRole::Meta, asset.appearance.clone())
                    .id(SharedString::from(format!("asset-look-{id}")))
                    .theme(self.theme)
                    .whitespace_normal(),
            );
        }
        let prompt = if asset.picture_prompt.trim().is_empty() {
            asset.appearance.clone()
        } else {
            asset.picture_prompt.clone()
        };
        card = card.child(self.fold_section(
            format!("asset-prompt-{id}"),
            self.labels.picture_note.clone(),
            prompt,
            false,
            cx,
        ));
        if !asset.error.is_empty() {
            card = card.child(self.fail_block(
                format!("asset-error-{id}"),
                self.human_card_error(&asset.error, true),
                asset.error.clone(),
                cx,
            ));
        }
        let mut actions = v_flex().w_full().gap(px(12.));
        if self.upload_open {
            actions = actions.child(self.field_block(
                self.labels.path_hint.clone(),
                "studio-upload-path",
                self.path_field.clone(),
            ));
        }
        actions = actions.child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .child(
                    Button::new(
                        SharedString::from(format!("gen-{id}")),
                        self.labels.generate_image.clone(),
                    )
                    .primary()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::GenerateImage(id.clone()));
                        },
                    )),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("up-{upload_id}")),
                        self.labels.upload.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |this, _: &ClickEvent, _, cx| {
                            if this.upload_open {
                                let path = this.path_text(cx);
                                if path.trim().is_empty() {
                                    this.upload_open = false;
                                } else {
                                    cx.emit(StudioAction::UploadImage(
                                        upload_id.clone(),
                                    ));
                                }
                            } else {
                                this.upload_open = true;
                            }
                            cx.notify();
                        },
                    )),
                ),
        );
        card.child(actions)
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
                .child(self.guide(
                    self.labels.next_board.clone(),
                    "studio-next-board-empty",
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
        let mut column = v_flex()
            .w_full()
            .gap(px(20.))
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
                    .child(self.shot_monitor(selected.as_ref(), cx))
                    .child(self.shot_script(selected.as_ref(), cx)),
            )
            .into_any_element()
    }

    fn video_toolbar(
        &self,
        segments: &[SegmentCard],
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let mut actions =
            h_flex().gap(px(8.)).flex_wrap().child(self.action_button(
                "studio-break",
                self.labels.split.clone(),
                false,
                cx,
                StudioAction::BreakStoryboard,
            ));
        if !self.batch_ready {
            actions = actions.child(
                Button::new("studio-batch", self.labels.batch.clone())
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.batch_ready = true;
                        cx.notify();
                    })),
            );
        }
        let row = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(px(16.))
            .child(actions)
            .child(
                self.guide(self.labels.next_board.clone(), "studio-next-board"),
            );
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
        let mut list = v_flex().w(px(96.)).flex_none().gap(px(12.));
        for segment in segments {
            let id = segment.id.to_string();
            let shot = id.clone();
            let mut title = short_title(&segment.title);
            if segment.join.as_ref() == "continue" {
                title = format!("{} {title}", self.labels.continue_shot);
            }
            let selected = selected_id == Some(segment.id.as_ref());
            list = list.child(
                interactive(
                    SharedString::from(format!("shot-{id}")),
                    title.clone(),
                    &self.theme,
                )
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .cursor_pointer()
                .child(self.shot_thumb(segment, &id, selected))
                .child(
                    Text::new(TextRole::Meta, title)
                        .id(SharedString::from(format!("shot-name-{id}")))
                        .theme(self.theme)
                        .truncate(),
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.selected_segment = Some(shot.clone());
                        cx.notify();
                    },
                )),
            );
        }
        list
    }

    fn shot_thumb(
        &self,
        segment: &SegmentCard,
        id: &str,
        selected: bool,
    ) -> Div {
        let mut frame = div()
            .w_full()
            .h(px(128.))
            .flex_none()
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .border_1()
            .border_color(if selected {
                self.theme.ink()
            } else {
                self.theme.hairline()
            })
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = segment.takes.iter().find_map(|take| {
            take.poster_rel.as_deref().and_then(|rel| self.cached(rel))
        }) {
            frame = frame.child(
                gpui::img(image)
                    .w_full()
                    .h(px(128.))
                    .object_fit(gpui::ObjectFit::Cover),
            );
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
        }
        frame
    }

    fn shot_script(
        &self,
        segment: Option<&SegmentCard>,
        cx: &Context<'_, Self>,
    ) -> Div {
        let Some(segment) = segment else {
            return v_flex().w(px(300.)).flex_none();
        };
        let id = segment.id.to_string();
        let mut mentions = h_flex().flex_wrap().gap(px(6.));
        for name in &segment.mentions {
            let segment_id = id.clone();
            let mention = name.to_string();
            mentions = mentions.child(
                filter_chip(
                    SharedString::from(format!(
                        "mention-{segment_id}-{mention}"
                    )),
                    name.clone(),
                    false,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::InsertMention(format!(
                            "{segment_id}|{mention}"
                        )));
                    },
                )),
            );
        }
        let story = if segment.story.trim().is_empty() {
            segment.mood.clone()
        } else if segment.mood.trim().is_empty() {
            segment.story.clone()
        } else {
            SharedString::from(format!("{} · {}", segment.story, segment.mood))
        };
        let mut column = v_flex()
            .w(px(300.))
            .flex_none()
            .gap(px(16.))
            .child(
                Title::new(TitleLevel::Card, segment.title.clone())
                    .id(SharedString::from(format!("shot-title-{id}")))
                    .theme(self.theme),
            )
            .child(self.fold_section(
                format!("shot-story-{id}"),
                self.labels.shot_note.clone(),
                story,
                true,
                cx,
            ))
            .child(self.fold_section(
                format!("shot-prompt-{id}"),
                self.labels.sent_prompt.clone(),
                segment.prompt.clone(),
                false,
                cx,
            ));
        if !segment.error.is_empty() {
            column = column.child(self.fail_block(
                format!("shot-error-{id}"),
                self.human_card_error(&segment.error, false),
                segment.error.clone(),
                cx,
            ));
        }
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
            return v_flex().flex_1().min_w(px(420.));
        };
        let id = segment.id.to_string();
        let (state, _) = self.shot_state_view(segment);
        let mut column = v_flex()
            .flex_1()
            .min_w(px(420.))
            .gap(px(12.))
            .child(self.monitor_poster(segment, &id))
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
            column = column.child(
                Text::new(
                    TextRole::Caption,
                    self.human_card_error(&segment.error, false),
                )
                .id(SharedString::from(format!("shot-fail-{id}")))
                .theme(self.theme)
                .whitespace_normal(),
            );
        }
        if !segment.takes.is_empty() {
            let mut takes = h_flex().w_full().gap(px(8.)).flex_wrap();
            for (index, take) in segment.takes.iter().enumerate() {
                takes = takes.child(self.take_row(take, index, cx));
            }
            column = column.child(takes);
        }
        let mut generate = Button::new(
            SharedString::from(format!("video-{id}")),
            self.labels.generate_video.clone(),
        )
        .theme(self.theme)
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::GenerateVideo(id.clone()));
        }));
        if !self.batch_ready {
            generate = generate.primary();
        }
        column.child(generate)
    }

    fn monitor_poster(&self, segment: &SegmentCard, id: &str) -> Div {
        let busy = is_busy(&segment.state);
        let failed = segment.state.as_ref() == "failed";
        let has_image = segment.takes.iter().any(|take| {
            take.poster_rel
                .as_deref()
                .is_some_and(|rel| self.cached(rel).is_some())
        });
        let mut frame = div()
            .w_full()
            .h(px(460.))
            .relative()
            .rounded(self.theme.modal_radius())
            .overflow_hidden()
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = segment.takes.iter().find_map(|take| {
            take.poster_rel.as_deref().and_then(|rel| self.cached(rel))
        }) {
            frame = frame.child(
                gpui::img(image)
                    .w_full()
                    .h(px(460.))
                    .object_fit(gpui::ObjectFit::Contain),
            );
        }
        if busy && has_image {
            frame = frame.child(
                v_flex()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .items_center()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(12.))
                    .bg(self.theme.scrim())
                    .child(ProgressRing::new(
                        28.0,
                        2.5,
                        stage_progress(&segment.state),
                        self.theme.control_border(),
                        self.theme.fill(),
                    ))
                    .child(loading_status(
                        SharedString::from(format!("shot-ring-{id}")),
                        self.labels.state_shooting.clone(),
                        &self.theme,
                    )),
            );
        } else if busy {
            frame = frame.child(
                v_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .gap(px(10.))
                    .child(ProgressRing::new(
                        42.0,
                        3.0,
                        stage_progress(&segment.state),
                        self.theme.control_border(),
                        self.theme.fill(),
                    ))
                    .child(loading_status(
                        SharedString::from(format!("shot-ring-{id}")),
                        self.labels.state_shooting.clone(),
                        &self.theme,
                    )),
            );
        } else if failed {
            frame = frame.child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .bg(self.theme.scrim())
                    .child(self.pill(
                        self.labels.fail_video.clone(),
                        PillTone::Danger,
                    )),
            );
        }
        frame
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
            .items_center()
            .gap(px(8.))
            .px(px(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .child(mark)
            .child(actions)
    }

    fn export_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let mut column = v_flex()
            .w_full()
            .gap(px(16.))
            .child(
                self.guide(self.labels.next_film.clone(), "studio-next-film"),
            )
            .child(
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
            );
        if self.snapshot.films.is_empty() {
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

    fn film_list(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.films.is_empty() {
            return div().into_any_element();
        }
        let mut card = v_flex().w_full().gap(px(4.));
        for (index, film) in self.snapshot.films.iter().enumerate() {
            if index > 0 {
                card = card.child(h_divider().theme(self.theme));
            }
            let (label, tone) = self.film_view(&film.status);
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
        let mut dock = v_flex()
            .w_full()
            .flex_none()
            .bg(self.theme.canvas())
            .child(h_divider().theme(self.theme));
        if self.tasks_open {
            let mut rows =
                v_flex().w_full().px(flowy_ui::PAGE_INSET).py(px(4.));
            for (index, task) in self.snapshot.tasks.iter().enumerate() {
                if index > 0 {
                    rows = rows.child(h_divider().theme(self.theme));
                }
                rows = rows.child(self.task_row(task, cx));
            }
            dock = dock.child(
                scroll_area("studio-tasks", &self.theme)
                    .max_h_viewport(px(240.))
                    .contain_scroll()
                    .child(rows),
            );
        }
        dock.child(self.task_bar(cx))
    }

    fn task_bar(&self, cx: &Context<'_, Self>) -> InteractiveDiv {
        let theme = self.theme;
        let open = self.tasks_open;
        let summary = self.task_bar_summary();
        let progress = self
            .snapshot
            .tasks
            .iter()
            .find(|task| is_busy(&task.stage))
            .map(|task| stage_progress(&task.stage));
        let chevron = if open {
            flowy_ui::icons::chevron_down()
        } else {
            flowy_ui::icons::chevron_up()
        };
        let mut bar =
            interactive("studio-tasks-toggle", summary.clone(), &theme)
                .w_full()
                .h(px(44.))
                .px(flowy_ui::PAGE_INSET)
                .flex()
                .items_center()
                .gap(px(10.))
                .cursor_pointer()
                .hover(move |style| style.bg(theme.soft()));
        if let Some(progress) = progress {
            bar = bar.child(ProgressRing::new(
                14.0,
                2.0,
                progress,
                theme.control_border(),
                theme.fill(),
            ));
        }
        bar.child(
            div().flex_1().min_w_0().overflow_hidden().child(
                Text::new(TextRole::Caption, summary)
                    .id("studio-tasks-summary")
                    .theme(theme)
                    .truncate(),
            ),
        )
        .child(chevron.size(px(14.)).flex_none().text_color(theme.muted()))
        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
            this.tasks_open = !this.tasks_open;
            cx.notify();
        }))
    }

    fn task_bar_summary(&self) -> String {
        if !self.tasks_open && self.snapshot.tasks.len() == 1 {
            let task = &self.snapshot.tasks[0];
            format!("{} · {}", self.task_heading(task), self.task_status(task))
        } else {
            format!("{} · {}", self.labels.tasks, self.snapshot.tasks.len())
        }
    }

    fn task_row(
        &self,
        task: &crate::model::TaskCard,
        cx: &Context<'_, Self>,
    ) -> Div {
        let id = task.id.to_string();
        let recover = id.clone();
        let force = id.clone();
        let mut actions = h_flex().gap(px(4.)).flex_none().items_center();
        if task.can_recover {
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("recover-{recover}")),
                    self.labels.recover.clone(),
                )
                .ghost()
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
            let cancel_id = id.clone();
            actions = actions.child(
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
        let heading = self.task_heading(task);
        let status = self.task_status(task);
        let preview = task.prompt_preview.clone();
        let task_id = id.clone();
        let theme = self.theme;
        h_flex()
            .w_full()
            .items_center()
            .gap(px(12.))
            .py(px(8.))
            .child(
                interactive(
                    SharedString::from(format!("task-row-{id}")),
                    heading.clone(),
                    &theme,
                )
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.focus_task(&task_id, cx);
                }))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div().flex_1().min_w_0().overflow_hidden().child(
                                Text::new(TextRole::Body, heading)
                                    .id(SharedString::from(format!(
                                        "task-label-{id}"
                                    )))
                                    .theme(self.theme)
                                    .truncate(),
                            ),
                        )
                        .child(
                            Text::new(TextRole::Caption, status)
                                .id(SharedString::from(format!(
                                    "task-stage-{id}"
                                )))
                                .theme(self.theme)
                                .truncate(),
                        ),
                )
                .when(!preview.trim().is_empty(), |col| {
                    col.child(
                        Text::new(TextRole::Meta, preview)
                            .id(SharedString::from(format!(
                                "task-preview-{id}"
                            )))
                            .theme(self.theme)
                            .truncate(),
                    )
                }),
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
        format!(
            "{} · {}",
            self.snapshot.aspect,
            self.style_label(&self.snapshot.style)
        )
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

    fn asset_state_view(&self, asset: &AssetCard) -> (String, PillTone) {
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

    fn shot_state_view(&self, segment: &SegmentCard) -> (String, PillTone) {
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

    fn film_view(&self, status: &str) -> (String, PillTone) {
        match status {
            "running" => {
                (self.labels.state_running.to_string(), PillTone::Active)
            }
            "completed" => {
                (self.labels.state_clip.to_string(), PillTone::Success)
            }
            "failed" => (self.labels.fail_video.to_string(), PillTone::Danger),
            "queued" => (self.labels.batch_done.to_string(), PillTone::Neutral),
            other => (other.to_string(), PillTone::Neutral),
        }
    }

    fn task_status(&self, task: &crate::model::TaskCard) -> String {
        if task.stage.as_ref() == "failed" {
            self.human_card_error(&task.error, task.kind.as_ref() == "image")
        } else {
            self.stage_copy(&task.stage)
        }
    }

    fn task_heading(&self, task: &crate::model::TaskCard) -> String {
        let kind = match task.kind.as_ref() {
            "image" => self.labels.picture_kind.to_string(),
            "video" => self.labels.shot_kind.to_string(),
            "speech" => self.labels.kind_speech.to_string(),
            other => other.to_string(),
        };
        if task.title.trim().is_empty() {
            kind
        } else {
            format!("{} · {kind}", task.title)
        }
    }

    fn duration_label(&self, duration: &str) -> String {
        format!(
            "{} {duration} {}",
            self.labels.duration, self.labels.seconds
        )
    }

    fn human_card_error(&self, error: &str, picture: bool) -> String {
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
            "unknown" | "unknown_submit" | "submission_unknown" => {
                self.labels.unknown_submit.to_string()
            }
            _ if picture => self.labels.fail_picture.to_string(),
            _ => self.labels.fail_video.to_string(),
        }
    }

    fn fold_open(&self, key: &str, default_open: bool) -> bool {
        if default_open {
            !self.closed_folds.contains(key)
        } else {
            self.open_folds.contains(key)
        }
    }

    fn set_fold(&mut self, key: &str, open: bool, default_open: bool) {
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

    fn fold_section(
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
                .py(px(10.))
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

    fn fail_block(
        &self,
        key: String,
        human: String,
        technical: SharedString,
        cx: &Context<'_, Self>,
    ) -> Div {
        v_flex()
            .w_full()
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

    fn focus_task(&mut self, task_id: &str, cx: &mut Context<'_, Self>) {
        let Some(task) = self
            .snapshot
            .tasks
            .iter()
            .find(|task| task.id.as_ref() == task_id)
            .cloned()
        else {
            return;
        };
        if !task.asset_id.is_empty() {
            let id = task.asset_id.to_string();
            self.selected_asset = Some(id.clone());
            self.open_folds.insert(format!("asset-prompt-{id}"));
            cx.emit(StudioAction::SelectStep(StudioStep::Assets));
        } else if !task.segment_id.is_empty() {
            let id = task.segment_id.to_string();
            self.selected_segment = Some(id.clone());
            self.open_folds.insert(format!("shot-prompt-{id}"));
            cx.emit(StudioAction::SelectStep(StudioStep::Video));
        }
        self.tasks_open = true;
        cx.notify();
    }

    fn preview_modal(
        &self,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let rel = self.preview_rel.as_deref()?;
        let image = self.cached(rel)?;
        Some(
            ModalShell::new(
                "studio-preview",
                self.labels.close_preview.clone(),
            )
            .title(self.labels.picture_kind.clone())
            .size(ModalSize::Large)
            .close_button(
                self.labels.close_preview.clone(),
                cx.listener(|this, _, _, cx| {
                    this.preview_rel = None;
                    cx.notify();
                }),
            )
            .body(
                gpui::img(image)
                    .w_full()
                    .max_h(px(640.))
                    .object_fit(gpui::ObjectFit::Contain),
            )
            .render(&self.theme, &self.ui, cx),
        )
    }

    fn stage_copy(&self, stage: &str) -> String {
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

struct RatioButton {
    id: SharedString,
    label: SharedString,
    width: f32,
    height: f32,
    active: bool,
    pick: StudioAction,
}

struct ModelOption {
    id: SharedString,
    name: SharedString,
    detail: SharedString,
    badge: SharedString,
    current: bool,
    muted: bool,
}

fn model_option(
    option: ModelOption,
    theme: ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let ModelOption {
        id,
        name,
        detail,
        badge,
        current,
        muted,
    } = option;
    let ink = if muted { theme.muted() } else { theme.ink() };
    let icon_color = if !muted && current {
        theme.status_active()
    } else {
        theme.muted()
    };
    let soft = theme.soft();
    let title = div()
        .min_w_0()
        .flex_1()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            flowy_ui::icons::sliders_horizontal()
                .size(px(13.))
                .flex_none()
                .text_color(icon_color),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .whitespace_nowrap()
                .truncate()
                .font_weight(FontWeight::MEDIUM)
                .text_color(ink)
                .child(name.clone()),
        )
        .when(!badge.is_empty(), |title| {
            title.child(plan_pill(badge, theme))
        });
    let title_row = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(title)
        .when(current, |row| {
            row.child(
                flowy_ui::icons::check()
                    .size(px(13.))
                    .flex_none()
                    .text_color(theme.status_active()),
            )
        });
    interactive(id, name, &theme)
        .w_full()
        .px(px(12.))
        .py(px(8.))
        .rounded(theme.radius_control())
        .flex()
        .flex_col()
        .gap(px(4.))
        .when(!muted, move |row| {
            row.cursor_pointer().hover(move |row| row.bg(soft))
        })
        .child(title_row)
        .when(!detail.is_empty(), |row| {
            row.child(
                div()
                    .font(flowy_ui::ui_font())
                    .text_size(theme.helper_size())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(detail),
            )
        })
        .on_click(on_click)
}

fn plan_pill(text: SharedString, theme: ResolvedTheme) -> Div {
    div()
        .flex_none()
        .px(px(6.))
        .py(px(1.))
        .rounded(theme.radius_pill())
        .bg(theme.soft())
        .font(flowy_ui::ui_font())
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(text)
}

fn frame_icon(width: f32, height: f32, color: Rgba) -> Div {
    div()
        .w(px(width))
        .h(px(height))
        .flex_none()
        .border_2()
        .border_color(color)
        .rounded(px(3.))
}

fn ratio_box(ratio: &str) -> (f32, f32) {
    let Some((raw_width, raw_height)) = ratio.split_once(':') else {
        return (18.0, 18.0);
    };
    let Ok(width) = raw_width.parse::<f32>() else {
        return (18.0, 18.0);
    };
    let Ok(height) = raw_height.parse::<f32>() else {
        return (18.0, 18.0);
    };
    if width <= 0.0 || height <= 0.0 {
        return (18.0, 18.0);
    }
    if width >= height {
        (20.0, (20.0 * height / width).max(9.0))
    } else {
        ((20.0 * width / height).max(9.0), 20.0)
    }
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

const PREF_RATIOS: [&str; 6] = ["21:9", "16:9", "4:3", "1:1", "3:4", "9:16"];

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpenModelMenu {
    Text,
    Image,
    Video,
}

impl OpenModelMenu {
    const fn key(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Video => "video",
        }
    }
}

fn is_busy(state: &str) -> bool {
    matches!(
        state,
        "submitting" | "polling" | "running" | "downloading" | "saving"
    )
}

fn stage_progress(state: &str) -> f32 {
    match state {
        "submitting" => 0.2,
        "polling" | "running" => 0.5,
        "downloading" => 0.75,
        "saving" => 0.9,
        "ready" | "completed" => 1.0,
        _ => 0.0,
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
