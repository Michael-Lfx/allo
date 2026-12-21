//! The studio view. Buttons emit [`StudioAction`]; the host performs them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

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

use crate::decode::{decode_image, decode_preview};
use crate::model::{
    AssetCard, ModelChoice, SegmentCard, ShotBind, SnapshotCard, StudioAction,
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
    duration_field: Entity<InputState>,
    note_field: Entity<InputState>,
    look_field: Entity<InputState>,
    story_field: Entity<InputState>,
    mood_field: Entity<InputState>,
    name_field: Entity<InputState>,
    styling_field: Entity<InputState>,
    editor: Option<Entity<ManuscriptEditor>>,
    raw_editor: Option<Entity<ManuscriptEditor>>,
    prompt_editor: Option<Entity<ManuscriptEditor>>,
    picture_editor: Option<Entity<ManuscriptEditor>>,
    prompt_shot: Option<String>,
    picture_asset: Option<String>,
    note_asset: Option<String>,
    editor_generation: u64,
    images: HashMap<String, CachedImage>,
    selected_segment: Option<String>,
    selected_asset: Option<String>,
    preview_rel: Option<String>,
    player: Option<PlayerState>,
    open_folds: HashSet<String>,
    closed_folds: HashSet<String>,
    upload_open: bool,
    batch_ready: bool,
    prefs_open: bool,
    open_model_menu: Option<OpenModelMenu>,
    asset_filter: SharedString,
    ref_picker_open: bool,
    export_picks: Option<HashSet<String>>,
    shot_filter: SharedString,
    shot_picks: HashSet<String>,
    snapshot_kind: Option<SharedString>,
    selected_styling: Option<String>,
    batch_bind_open: bool,
    batch_scene: SharedString,
    batch_ops: HashMap<String, bool>,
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
        let duration_field = cx.new(|cx| InputState::new(window, cx));
        let note_field = cx.new(|cx| InputState::new(window, cx));
        let look_field = cx.new(|cx| InputState::new(window, cx));
        let story_field = cx.new(|cx| InputState::new(window, cx));
        let mood_field = cx.new(|cx| InputState::new(window, cx));
        let name_field = cx.new(|cx| InputState::new(window, cx));
        let styling_field = cx.new(|cx| InputState::new(window, cx));
        Self {
            snapshot: StudioSnapshot::default(),
            labels,
            theme,
            focus,
            title,
            path_field,
            duration_field,
            note_field,
            look_field,
            story_field,
            mood_field,
            name_field,
            styling_field,
            editor: None,
            raw_editor: None,
            prompt_editor: None,
            picture_editor: None,
            prompt_shot: None,
            picture_asset: None,
            note_asset: None,
            editor_generation: 0,
            images: HashMap::new(),
            selected_segment: None,
            selected_asset: None,
            preview_rel: None,
            player: None,
            open_folds: HashSet::new(),
            closed_folds: HashSet::new(),
            upload_open: false,
            batch_ready: false,
            prefs_open: false,
            open_model_menu: None,
            asset_filter: SharedString::from("all"),
            ref_picker_open: false,
            export_picks: None,
            shot_filter: SharedString::from("all"),
            shot_picks: HashSet::new(),
            snapshot_kind: None,
            selected_styling: None,
            batch_bind_open: false,
            batch_scene: SharedString::from("keep"),
            batch_ops: HashMap::new(),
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
        if self.labels != labels {
            self.labels = labels;
        }
    }

    #[must_use]
    pub fn same_chrome(
        &self,
        labels: &StudioLabels,
        theme: ResolvedTheme,
    ) -> bool {
        self.labels == *labels && self.theme == theme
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
        let raw = snapshot.raw_script.clone();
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
                    labels.clone(),
                    self.theme,
                    window,
                    cx,
                )
            }));
            self.raw_editor = Some(cx.new(|cx| {
                ManuscriptEditor::new(
                    raw,
                    Vec::new(),
                    labels,
                    self.theme,
                    window,
                    cx,
                )
            }));
        }
        merge_images(&mut self.images, &root, &self.snapshot);
        if let Some(asset) = self.current_asset().cloned()
            && self.picture_asset.as_deref() == Some(asset.id.as_ref())
            && self.picture_editor.as_ref().is_some_and(|editor| {
                !editor.read(cx).is_dirty()
                    && editor.read(cx).save_request().text
                        != asset.picture_prompt.as_ref()
            })
        {
            self.picture_asset = None;
        }
        self.sync_asset_fields(window, cx);
        if let Some(segment) = self
            .selected_segment
            .as_deref()
            .and_then(|id| {
                self.snapshot
                    .segments
                    .iter()
                    .find(|segment| segment.id.as_ref() == id)
            })
            .or_else(|| self.snapshot.segments.first())
            .cloned()
        {
            if self.prompt_shot.as_deref() == Some(segment.id.as_ref())
                && self.prompt_editor.as_ref().is_some_and(|editor| {
                    !editor.read(cx).is_dirty()
                        && editor.read(cx).save_request().text
                            != segment.prompt.as_ref()
                })
            {
                self.prompt_shot = None;
            }
            self.sync_shot_editor(&segment, window, cx);
        }
        cx.notify();
    }

    pub fn open_player(&mut self, rel: String, cx: &mut Context<'_, Self>) {
        self.preview_rel = None;
        self.player = Some(PlayerState {
            rel,
            clips: Vec::new(),
            decoded: HashMap::new(),
            index: 0,
            playing: true,
            loading: true,
            failed: false,
            decoding: false,
            ticking: false,
            generation: self.player_generation().saturating_add(1),
        });
        cx.notify();
    }

    pub fn set_player_clips(
        &mut self,
        rel: &str,
        clips: Vec<Vec<u8>>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.rel != rel {
            return;
        }
        if clips.is_empty() {
            player.loading = false;
            player.failed = true;
            player.playing = false;
            cx.notify();
            return;
        }
        player.clips = clips.into_iter().map(Arc::<[u8]>::from).collect();
        player.decoded.clear();
        player.index = 0;
        player.loading = true;
        player.failed = false;
        player.playing = true;
        player.decoding = false;
        let generation = player.generation;
        cx.notify();
        self.prefetch_player(generation, cx);
    }

    pub fn fail_player(&mut self, rel: &str, cx: &mut Context<'_, Self>) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.rel != rel {
            return;
        }
        player.loading = false;
        player.failed = true;
        player.playing = false;
        player.decoding = false;
        cx.notify();
    }

    fn player_generation(&self) -> u64 {
        self.player.as_ref().map_or(0, |player| player.generation)
    }

    fn prefetch_player(&mut self, generation: u64, cx: &mut Context<'_, Self>) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.generation != generation
            || player.decoding
            || player.failed
            || player.clips.is_empty()
        {
            return;
        }
        let jobs = player_decode_jobs(player);
        Self::retain_player_window(player);
        if jobs.is_empty() {
            self.finish_player_ready(generation, cx);
            return;
        }
        player.decoding = true;
        cx.spawn(async move |this, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    jobs.into_iter()
                        .filter_map(|(index, bytes)| {
                            decode_preview(&bytes).map(|image| (index, image))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |desk, cx| {
                desk.finish_prefetch(generation, decoded, cx);
            });
        })
        .detach();
    }

    fn finish_prefetch(
        &mut self,
        generation: u64,
        decoded: Vec<(usize, Arc<RenderImage>)>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.generation != generation {
            return;
        }
        player.decoding = false;
        let decoded_any = !decoded.is_empty();
        for (index, image) in decoded {
            player.decoded.insert(index, image);
        }
        Self::retain_player_window(player);
        if !decoded_any && player.decoded.is_empty() {
            player.loading = false;
            player.failed = true;
            player.playing = false;
            cx.notify();
            return;
        }
        self.finish_player_ready(generation, cx);
        self.prefetch_player(generation, cx);
    }

    fn finish_player_ready(
        &mut self,
        generation: u64,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(player) = self.player.as_mut() else {
            return;
        };
        if player.generation != generation {
            return;
        }
        if !player.decoded.contains_key(&player.index) {
            let len = player.clips.len();
            let mut found = None;
            for offset in 0..len {
                let index = (player.index + offset) % len;
                if player.decoded.contains_key(&index) {
                    found = Some(index);
                    break;
                }
            }
            let Some(index) = found else {
                return;
            };
            player.index = index;
        }
        player.loading = false;
        let start = !player.ticking && player.playing && !player.failed;
        if start {
            player.ticking = true;
        }
        cx.notify();
        if start {
            Self::arm_player(generation, cx);
        }
    }

    fn retain_player_window(player: &mut PlayerState) {
        let len = player.clips.len();
        if len == 0 {
            player.decoded.clear();
            return;
        }
        let start = player.index;
        player.decoded.retain(|index, _| {
            let ahead = if *index >= start {
                *index - start
            } else {
                len - (start - *index)
            };
            ahead < PLAYER_WINDOW
        });
    }

    fn arm_player(generation: u64, cx: &Context<'_, Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(83))
                    .await;
                let keep = this
                    .update(cx, |desk, cx| desk.advance_player(generation, cx))
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn advance_player(
        &mut self,
        generation: u64,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let Some(player) = self.player.as_mut() else {
            return false;
        };
        if player.generation != generation {
            return false;
        }
        if player.failed || player.clips.is_empty() {
            return false;
        }
        if !player.playing {
            return true;
        }
        let next = player.index.saturating_add(1) % player.clips.len();
        if player.decoded.contains_key(&next) {
            player.index = next;
            Self::retain_player_window(player);
            cx.notify();
        }
        self.prefetch_player(generation, cx);
        true
    }

    pub fn title_text(&self, cx: &App) -> String {
        self.title.read(cx).value().to_string()
    }

    pub fn path_text(&self, cx: &App) -> String {
        self.path_field.read(cx).value().to_string()
    }

    pub fn name_text(&self, cx: &App) -> String {
        self.name_field.read(cx).value().to_string()
    }

    pub fn note_text(&self, cx: &App) -> String {
        self.note_field.read(cx).value().to_string()
    }

    pub fn look_text(&self, cx: &App) -> String {
        self.look_field.read(cx).value().to_string()
    }

    pub fn story_text(&self, cx: &App) -> String {
        self.story_field.read(cx).value().to_string()
    }

    pub fn mood_text(&self, cx: &App) -> String {
        self.mood_field.read(cx).value().to_string()
    }

    pub fn picture_text(&self, cx: &App) -> String {
        self.picture_editor
            .as_ref()
            .map_or_else(String::new, |editor| {
                editor.read(cx).save_request().text
            })
    }

    pub fn styling_text(&self, cx: &App) -> String {
        self.styling_field.read(cx).value().to_string()
    }

    #[must_use]
    pub fn selected_styling_id(&self) -> Option<String> {
        self.selected_styling.clone()
    }

    #[must_use]
    pub fn batch_bind_plan(&self) -> (String, Vec<(String, bool)>) {
        let ops = self
            .batch_ops
            .iter()
            .map(|(id, add)| (id.clone(), *add))
            .collect();
        (self.batch_scene.to_string(), ops)
    }

    pub fn duration_text(&self, cx: &App) -> String {
        self.duration_field.read(cx).value().to_string()
    }

    pub fn script_request(
        &self,
        cx: &App,
    ) -> Option<flowy_manuscript::SaveRequest> {
        self.editor
            .as_ref()
            .map(|editor| editor.read(cx).save_request())
    }

    pub fn raw_request(
        &self,
        cx: &App,
    ) -> Option<flowy_manuscript::SaveRequest> {
        self.raw_editor
            .as_ref()
            .map(|editor| editor.read(cx).save_request())
    }

    pub fn prompt_text(&self, cx: &App) -> String {
        self.prompt_editor
            .as_ref()
            .map_or_else(String::new, |editor| {
                editor.read(cx).save_request().text
            })
    }

    pub fn confirm_script(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(editor) = &self.editor {
            editor.update(cx, ManuscriptEditor::confirm_saved);
        }
        if let Some(editor) = &self.raw_editor {
            editor.update(cx, ManuscriptEditor::confirm_saved);
        }
    }

    #[must_use]
    pub fn batch_ids(&self) -> Vec<String> {
        if self.shot_picks.is_empty() {
            Vec::new()
        } else {
            self.shot_picks.iter().cloned().collect()
        }
    }

    #[must_use]
    pub fn export_ids(&self) -> Vec<String> {
        let ready = self.ready_shot_ids();
        match &self.export_picks {
            Some(picks) => {
                ready.into_iter().filter(|id| picks.contains(id)).collect()
            }
            None => ready,
        }
    }

    fn ready_shot_ids(&self) -> Vec<String> {
        self.snapshot
            .segments
            .iter()
            .filter(|segment| !segment.takes.is_empty())
            .map(|segment| segment.id.to_string())
            .collect()
    }

    fn manuscript_labels(&self) -> ManuscriptLabels {
        ManuscriptLabels {
            reading: self.labels.script.to_string(),
            editing: self.labels.script.to_string(),
            outline: self.labels.episodes.to_string(),
            conflict: self.labels.credits_low.to_string(),
            adopt: self.labels.save.to_string(),
            keep: self.labels.cancel.to_string(),
        }
    }

    fn sync_shot_editor(
        &mut self,
        segment: &SegmentCard,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.prompt_shot.as_deref() == Some(segment.id.as_ref())
            && self.prompt_editor.is_some()
        {
            return;
        }
        self.prompt_shot = Some(segment.id.to_string());
        let labels = self.manuscript_labels();
        let prompt = segment.prompt.to_string();
        self.prompt_editor = Some(cx.new(|cx| {
            ManuscriptEditor::new(
                prompt,
                Vec::new(),
                labels,
                self.theme,
                window,
                cx,
            )
        }));
        self.duration_field.update(cx, |field, cx| {
            field.set_value(segment.duration.to_string(), window, cx);
        });
        self.story_field.update(cx, |field, cx| {
            field.set_value(segment.story.to_string(), window, cx);
        });
        self.mood_field.update(cx, |field, cx| {
            field.set_value(segment.mood.to_string(), window, cx);
        });
    }

    fn current_asset(&self) -> Option<&AssetCard> {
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

    fn sync_asset_fields(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(asset) = self.current_asset().cloned() else {
            return;
        };
        let id = asset.id.to_string();
        if self.note_asset.as_deref() != Some(id.as_str()) {
            self.note_asset = Some(id.clone());
            self.note_field.update(cx, |field, cx| {
                field.set_value(asset.notes.to_string(), window, cx);
            });
            let look = if let Some(styling) = self.selected_styling.as_deref() {
                asset
                    .stylings
                    .iter()
                    .find(|card| card.id.as_ref() == styling)
                    .map_or_else(
                        || asset.look.to_string(),
                        |card| card.styling.to_string(),
                    )
            } else {
                asset.look.to_string()
            };
            self.look_field.update(cx, |field, cx| {
                field.set_value(look, window, cx);
            });
        }
        if self.picture_asset.as_deref() == Some(id.as_str())
            && self.picture_editor.is_some()
        {
            return;
        }
        self.picture_asset = Some(id);
        let labels = self.manuscript_labels();
        let prompt = asset.picture_prompt.to_string();
        self.picture_editor = Some(cx.new(|cx| {
            ManuscriptEditor::new(
                prompt,
                Vec::new(),
                labels,
                self.theme,
                window,
                cx,
            )
        }));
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
        let player = self.player_modal(cx);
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
            .children(player)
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
            .child(self.asset_fill_button(cx))
            .child(self.asset_board(cx))
            .into_any_element()
    }

    fn episode(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        v_flex()
            .size_full()
            .child(self.episode_header(cx))
            .child(h_divider().theme(self.theme))
            .child(
                scroll_area("studio-episode", &self.theme)
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.episode_body(cx)),
            )
            .into_any_element()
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
                            "studio-save-raw",
                            self.labels.save_raw.clone(),
                            false,
                            cx,
                            StudioAction::SaveRaw,
                        ))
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
                        ))
                        .child(self.action_button(
                            "studio-skip-rewrite",
                            self.labels.skip_rewrite.clone(),
                            false,
                            cx,
                            StudioAction::SkipRewrite,
                        ))
                        .child(
                            Button::new(
                                "studio-fill-sample",
                                self.labels.fill_sample.clone(),
                            )
                            .ghost()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                |this, _: &ClickEvent, window, cx| {
                                    if let Some(editor) = &this.raw_editor {
                                        editor.update(cx, |editor, cx| {
                                            editor.restore_unsent(
                                                SAMPLE_STORY,
                                                window,
                                                cx,
                                            );
                                        });
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(self.snapshot_toggle("script", cx))
                        .child(self.action_button(
                            "studio-next-assets",
                            self.labels.next_assets.clone(),
                            false,
                            cx,
                            StudioAction::SelectStep(StudioStep::Assets),
                        )),
                );
        if self.snapshot.script.trim().is_empty()
            && self.snapshot.raw_script.trim().is_empty()
        {
            column = column.child(
                Notice::new("studio-no-script", self.labels.no_script.clone())
                    .bordered()
                    .theme(self.theme),
            );
        }
        if self.snapshot_kind.as_deref() == Some("script") {
            column = column.child(self.snapshot_list(
                &self.snapshot.script_snapshots,
                "script",
                cx,
            ));
        }
        let mut panes =
            h_flex().w_full().gap(px(16.)).items_start().flex_wrap();
        panes = panes.child(self.script_pane(
            self.labels.raw_script.clone(),
            "studio-raw-pane",
            self.raw_editor.as_ref(),
        ));
        panes = panes.child(self.script_pane(
            self.labels.rewrite_script.clone(),
            "studio-script-pane",
            self.editor.as_ref(),
        ));
        column.child(panes).into_any_element()
    }

    fn script_pane(
        &self,
        title: SharedString,
        id: &'static str,
        editor: Option<&Entity<ManuscriptEditor>>,
    ) -> Div {
        let mut pane = v_flex().flex_1().min_w(px(320.)).gap(px(8.)).child(
            Text::new(TextRole::Caption, title)
                .id(SharedString::from(id))
                .theme(self.theme),
        );
        if let Some(editor) = editor {
            pane = pane.child(editor.clone());
        }
        pane
    }

    fn snapshot_toggle(
        &self,
        kind: &'static str,
        cx: &Context<'_, Self>,
    ) -> Button {
        Button::new(
            SharedString::from(format!("studio-snapshots-{kind}")),
            self.labels.snapshots.clone(),
        )
        .ghost()
        .theme(self.theme)
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            if this.snapshot_kind.as_deref() == Some(kind) {
                this.snapshot_kind = None;
            } else {
                this.snapshot_kind = Some(kind.into());
            }
            cx.notify();
        }))
    }

    fn snapshot_list(
        &self,
        items: &[SnapshotCard],
        kind: &'static str,
        cx: &Context<'_, Self>,
    ) -> Div {
        let mut column =
            v_flex().w_full().gap(px(8.)).child(self.action_button(
                "studio-snapshot-save",
                self.labels.snapshot_save.clone(),
                false,
                cx,
                StudioAction::SaveSnapshot(kind.to_string()),
            ));
        if items.is_empty() {
            return column.child(
                Text::new(TextRole::Meta, self.labels.snapshot_empty.clone())
                    .id("studio-snapshot-empty")
                    .theme(self.theme),
            );
        }
        for item in items {
            let id = item.id.to_string();
            column = column.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Text::new(
                            TextRole::Body,
                            format!("{} · {}", item.count, item.summary),
                        )
                        .id(SharedString::from(format!("snap-{id}")))
                        .theme(self.theme)
                        .truncate(),
                    )
                    .child(self.action_button(
                        "studio-snapshot-restore",
                        self.labels.snapshot_restore.clone(),
                        false,
                        cx,
                        StudioAction::RestoreSnapshot(id),
                    )),
            );
        }
        column
    }

    fn asset_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.script.trim().is_empty() {
            return self.step_block(
                "studio-assets-block",
                self.labels.script_first.clone(),
                self.labels.goto_script.clone(),
                StudioStep::Script,
                cx,
            );
        }
        let empty = self.snapshot.assets.is_empty();
        let ready = self
            .snapshot
            .assets
            .iter()
            .filter(|asset| asset.image_rel.is_some())
            .count();
        let total = self.snapshot.assets.len();
        let mut column = v_flex().w_full().gap(px(16.)).child(
            v_flex()
                .w_full()
                .gap(px(8.))
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .flex_wrap()
                        .child(
                            h_flex()
                                .gap(px(8.))
                                .flex_wrap()
                                .child(self.action_button(
                                    "studio-extract-characters",
                                    self.labels.extract_characters.clone(),
                                    empty,
                                    cx,
                                    StudioAction::ExtractKind(
                                        "characters".into(),
                                    ),
                                ))
                                .child(self.action_button(
                                    "studio-extract-scenes",
                                    self.labels.extract_scenes.clone(),
                                    false,
                                    cx,
                                    StudioAction::ExtractKind("scenes".into()),
                                ))
                                .child(self.action_button(
                                    "studio-extract-props",
                                    self.labels.extract_props.clone(),
                                    false,
                                    cx,
                                    StudioAction::ExtractKind("props".into()),
                                ))
                                .child(self.action_button(
                                    "studio-extract",
                                    self.labels.extract_all.clone(),
                                    false,
                                    cx,
                                    StudioAction::Extract,
                                ))
                                .child(self.action_button(
                                    "studio-batch-characters",
                                    self.labels.batch_characters.clone(),
                                    false,
                                    cx,
                                    StudioAction::BatchImagesKind(
                                        "character".into(),
                                    ),
                                ))
                                .child(self.action_button(
                                    "studio-batch-scenes",
                                    self.labels.batch_scenes.clone(),
                                    false,
                                    cx,
                                    StudioAction::BatchImagesKind(
                                        "scene".into(),
                                    ),
                                ))
                                .child(self.action_button(
                                    "studio-batch-props",
                                    self.labels.batch_props.clone(),
                                    false,
                                    cx,
                                    StudioAction::BatchImagesKind(
                                        "prop".into(),
                                    ),
                                ))
                                .child(self.asset_fill_button(cx)),
                        )
                        .child(self.action_button(
                            "studio-next-video",
                            self.labels.next_video.clone(),
                            true,
                            cx,
                            StudioAction::SelectStep(StudioStep::Video),
                        )),
                )
                .child(
                    Text::new(
                        TextRole::Caption,
                        format!("{ready}/{total} {}", self.labels.assets_ready),
                    )
                    .id("studio-assets-ready")
                    .theme(self.theme),
                )
                .child(self.asset_filters(cx))
                .child(self.asset_add_row(cx))
                .child(
                    self.guide(
                        self.labels.next_cast.clone(),
                        "studio-next-cast",
                    ),
                ),
        );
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

    fn asset_filters(&self, cx: &Context<'_, Self>) -> Div {
        let filters = [
            ("all", self.labels.filter_all.clone()),
            ("character", self.labels.kind_character.clone()),
            ("scene", self.labels.kind_scene.clone()),
            ("prop", self.labels.kind_prop.clone()),
        ];
        let mut row = h_flex().gap(px(8.)).flex_wrap();
        for (id, label) in filters {
            let selected = self.asset_filter.as_ref() == id;
            let pick = id.to_string();
            row = row.child(
                filter_chip(
                    SharedString::from(format!("studio-asset-filter-{id}")),
                    label,
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.asset_filter = pick.clone().into();
                        cx.notify();
                    },
                )),
            );
        }
        row
    }

    fn asset_add_row(&self, cx: &Context<'_, Self>) -> Div {
        let kind = if self.asset_filter.as_ref() == "all" {
            "character"
        } else {
            self.asset_filter.as_ref()
        };
        h_flex()
            .w_full()
            .gap(px(8.))
            .items_end()
            .flex_wrap()
            .child(self.field_block(
                self.labels.name_hint.clone(),
                "studio-asset-name",
                self.name_field.clone(),
            ))
            .child(self.action_button(
                "studio-add-asset",
                self.labels.add_asset.clone(),
                false,
                cx,
                StudioAction::AddAsset(kind.to_string()),
            ))
    }

    fn asset_fill_button(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        let missing = self.missing_asset_count();
        if missing == 0 {
            return div().into_any_element();
        }
        let ready = self
            .snapshot
            .assets
            .iter()
            .any(|asset| asset.image_rel.is_some());
        let label = if ready {
            self.labels.fill_assets.clone()
        } else {
            self.labels.generate_all_assets.clone()
        };
        self.action_button(
            "studio-fill-assets",
            label,
            true,
            cx,
            StudioAction::BatchImages,
        )
        .into_any_element()
    }

    fn missing_asset_count(&self) -> usize {
        self.snapshot
            .assets
            .iter()
            .filter(|asset| {
                asset.image_rel.is_none()
                    && !is_busy(&asset.state)
                    && asset.state.as_ref() != "queued"
            })
            .count()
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
            if self.asset_filter.as_ref() != "all"
                && asset.kind.as_ref() != self.asset_filter.as_ref()
            {
                continue;
            }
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
        let mut line = format!("{kind} · {label}");
        if !asset.stylings.is_empty() {
            line =
                format!("{line} · {}", asset.stylings.len().saturating_add(1));
        }
        if asset.voice_rel.is_some() {
            line = format!("{line} · {}", self.labels.voice_title);
        }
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
        } else if asset.state.as_ref() == "failed" {
            frame = frame.child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .bg(theme.scrim())
                    .child(self.pill(
                        self.labels.fail_picture.clone(),
                        PillTone::Danger,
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
        let delete_id = id.clone();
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
        card = card.child(self.field_block(
            self.labels.notes_hint.clone(),
            "studio-asset-notes",
            self.note_field.clone(),
        ));
        if asset.kind.as_ref() != "prop" && self.selected_styling.is_none() {
            card = card.child(self.field_block(
                self.labels.look_hint.clone(),
                "studio-asset-look",
                self.look_field.clone(),
            ));
        }
        card = card.child(self.action_button(
            "studio-save-notes",
            self.labels.save_notes.clone(),
            false,
            cx,
            StudioAction::SaveAssetNotes(id.clone()),
        ));
        card = card.child(
            Text::new(TextRole::Caption, self.labels.picture_note.clone())
                .id(SharedString::from(format!("asset-prompt-label-{id}")))
                .theme(self.theme),
        );
        if let Some(editor) = &self.picture_editor {
            card = card.child(editor.clone());
        }
        let prompt_id = id.clone();
        let regen_id = id.clone();
        card = card.child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .child(
                    Button::new(
                        SharedString::from(format!("asset-prompt-save-{id}")),
                        self.labels.picture_save.clone(),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::SavePicturePrompt(
                                prompt_id.clone(),
                            ));
                        },
                    )),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("asset-prompt-regen-{id}")),
                        self.labels.picture_regen.clone(),
                    )
                    .ghost()
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::GenerateAssetPrompt(
                                regen_id.clone(),
                            ));
                        },
                    )),
                ),
        );
        if asset.kind.as_ref() == "character" {
            card = card.child(self.styling_strip(asset, cx));
            card = card.child(self.voice_block(asset, cx));
        }
        if !asset.error.is_empty() {
            card = card.child(self.fail_block(
                format!("asset-error-{id}"),
                self.human_card_error(&asset.error, true),
                asset.error.clone(),
                cx,
            ));
        }
        if let Some(task) = self.asset_task(&id) {
            card = card.child(self.task_actions(task, cx));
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
                        if is_busy(&asset.state) {
                            self.labels.state_drawing.clone()
                        } else {
                            self.labels.generate_image.clone()
                        },
                    )
                    .primary()
                    .disabled(is_busy(&asset.state))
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
                                } else if let Some(styling) =
                                    this.selected_styling.clone()
                                {
                                    cx.emit(StudioAction::UploadStyling(
                                        format!("{upload_id}|{styling}"),
                                    ));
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
                )
                .child(self.action_button(
                    "studio-delete-asset",
                    self.labels.delete_asset.clone(),
                    false,
                    cx,
                    StudioAction::DeleteAsset(delete_id),
                )),
        );
        card.child(actions)
    }

    fn styling_strip(&self, asset: &AssetCard, cx: &Context<'_, Self>) -> Div {
        let bible = asset.id.to_string();
        let mut row = h_flex().w_full().gap(px(6.)).flex_wrap();
        let default_on = self.selected_styling.is_none();
        row = row.child(
            filter_chip(
                SharedString::from(format!("styling-default-{bible}")),
                self.labels.styling_default.clone(),
                default_on,
                &self.theme,
            )
            .on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| {
                    this.selected_styling = None;
                    this.note_asset = None;
                    this.sync_asset_fields(window, cx);
                    cx.notify();
                },
            )),
        );
        for styling in &asset.stylings {
            let id = styling.id.to_string();
            let selected =
                self.selected_styling.as_deref() == Some(id.as_str());
            let pick = id.clone();
            row = row.child(
                filter_chip(
                    SharedString::from(format!("styling-{id}")),
                    styling.name.clone(),
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, window, cx| {
                        this.selected_styling = Some(pick.clone());
                        this.note_asset = None;
                        this.sync_asset_fields(window, cx);
                        cx.notify();
                    },
                )),
            );
        }
        let mut column = v_flex().w_full().gap(px(8.)).child(row);
        column = column.child(self.field_block(
            self.labels.styling_name.clone(),
            "studio-styling-name",
            self.styling_field.clone(),
        ));
        column = column.child(self.field_block(
            self.labels.styling_look.clone(),
            "studio-styling-look",
            self.look_field.clone(),
        ));
        column = column.child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .child(self.action_button(
                    "studio-add-styling",
                    self.labels.styling_add.clone(),
                    false,
                    cx,
                    StudioAction::AddStyling(bible.clone()),
                ))
                .child(self.action_button(
                    "studio-save-styling",
                    self.labels.save_styling.clone(),
                    false,
                    cx,
                    StudioAction::SaveStyling(bible.clone()),
                ))
                .children(self.selected_styling.as_ref().map(|styling| {
                    let payload = format!("{bible}|{styling}");
                    let generate = payload.clone();
                    h_flex()
                        .gap(px(8.))
                        .child(
                            Button::new(
                                "studio-gen-styling",
                                self.labels.generate_image.clone(),
                            )
                            .primary()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    cx.emit(StudioAction::GenerateStyling(
                                        generate.clone(),
                                    ));
                                },
                            )),
                        )
                        .child(
                            Button::new(
                                "studio-del-styling",
                                self.labels.delete_asset.clone(),
                            )
                            .ghost()
                            .theme(self.theme)
                            .on_click(cx.listener(
                                move |_this, _: &ClickEvent, _, cx| {
                                    cx.emit(StudioAction::DeleteStyling(
                                        payload.clone(),
                                    ));
                                },
                            )),
                        )
                })),
        );
        if let Some(styling) = self.selected_styling.as_deref()
            && let Some(card) = asset
                .stylings
                .iter()
                .find(|card| card.id.as_ref() == styling)
        {
            column = column.child(
                Text::new(
                    TextRole::Meta,
                    if asset.image_rel.is_some() {
                        self.labels.styling_anchor_ready.clone()
                    } else {
                        self.labels.styling_anchor_pending.clone()
                    },
                )
                .id(SharedString::from(format!("styling-anchor-{styling}")))
                .theme(self.theme)
                .whitespace_normal(),
            );
            if let Some(rel) = card.image_rel.as_deref()
                && let Some(image) = self.cached(rel)
            {
                column = column.child(
                    gpui::img(image)
                        .w_full()
                        .h(px(160.))
                        .object_fit(gpui::ObjectFit::Cover),
                );
            }
        }
        column
    }

    fn voice_block(&self, asset: &AssetCard, cx: &Context<'_, Self>) -> Div {
        let id = asset.id.to_string();
        let upload_id = id.clone();
        let mut column = v_flex().w_full().gap(px(8.)).child(
            Text::new(TextRole::Caption, self.labels.voice_title.clone())
                .id(SharedString::from(format!("voice-title-{id}")))
                .theme(self.theme),
        );
        if let Some(rel) = asset.voice_rel.clone() {
            let play = rel;
            column = column.child(
                h_flex()
                    .gap(px(8.))
                    .flex_wrap()
                    .child(
                        Button::new(
                            SharedString::from(format!("voice-play-{id}")),
                            self.labels.voice_play.clone(),
                        )
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::Play(play.clone()));
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            SharedString::from(format!("voice-remove-{id}")),
                            self.labels.voice_remove.clone(),
                        )
                        .ghost()
                        .theme(self.theme)
                        .on_click(cx.listener(
                            move |_this, _: &ClickEvent, _, cx| {
                                cx.emit(StudioAction::RemoveVoice(id.clone()));
                            },
                        )),
                    ),
            );
        } else {
            column = column.child(
                Text::new(TextRole::Meta, self.labels.voice_hint.clone())
                    .id(SharedString::from(format!("voice-hint-{upload_id}")))
                    .theme(self.theme)
                    .whitespace_normal(),
            );
        }
        column.child(
            Button::new(
                SharedString::from(format!("voice-upload-{upload_id}")),
                self.labels.voice_upload.clone(),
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
                            cx.emit(StudioAction::UploadVoice(
                                upload_id.clone(),
                            ));
                        }
                    } else {
                        this.upload_open = true;
                    }
                    cx.notify();
                },
            )),
        )
    }

    fn video_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.script.trim().is_empty() {
            return self.step_block(
                "studio-video-block",
                self.labels.script_first.clone(),
                self.labels.goto_script.clone(),
                StudioStep::Script,
                cx,
            );
        }
        let segments = &self.snapshot.segments;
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
        let column = v_flex()
            .w_full()
            .gap(px(20.))
            .child(self.video_toolbar(segments, cx));
        column
            .child(
                h_flex()
                    .w_full()
                    .gap(px(12.))
                    .items_stretch()
                    .flex_wrap()
                    .child(self.shot_list(segments, selected_id.as_deref(), cx))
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
        let mut actions = h_flex()
            .gap(px(8.))
            .flex_wrap()
            .child(self.action_button(
                "studio-break",
                self.labels.split.clone(),
                false,
                cx,
                StudioAction::BreakStoryboard,
            ))
            .child(self.snapshot_toggle("storyboards", cx))
            .child(self.action_button(
                "studio-retry-failed",
                self.labels.retry_failed.clone(),
                false,
                cx,
                StudioAction::RetryFailed,
            ))
            .child(self.action_button(
                "studio-batch-prompts",
                self.labels.batch_prompts.clone(),
                false,
                cx,
                StudioAction::BatchPrompts,
            ))
            .child(
                Button::new(
                    "studio-batch-bind",
                    self.labels.batch_bind.clone(),
                )
                .ghost()
                .theme(self.theme)
                .on_click(cx.listener(
                    |this, _: &ClickEvent, _, cx| {
                        this.batch_bind_open = !this.batch_bind_open;
                        cx.notify();
                    },
                )),
            );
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
        actions = actions.child(self.action_button(
            "studio-next-export",
            self.labels.next_export.clone(),
            true,
            cx,
            StudioAction::SelectStep(StudioStep::Export),
        ));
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
        bar = bar.child(self.shot_filters(cx));
        bar = bar.child(self.shot_pick_actions(segments, cx));
        if self.batch_bind_open {
            bar = bar.child(self.batch_bind_panel(cx));
        }
        if self.snapshot_kind.as_deref() == Some("storyboards") {
            bar = bar.child(self.snapshot_list(
                &self.snapshot.board_snapshots,
                "storyboards",
                cx,
            ));
        }
        if self.batch_ready {
            bar = bar.child(self.batch_notice(segments, cx));
        }
        bar.into_any_element()
    }

    fn shot_filters(&self, cx: &Context<'_, Self>) -> Div {
        let filters = [
            ("all", self.labels.filter_all.clone()),
            ("waiting", self.labels.state_waiting.clone()),
            ("ready", self.labels.shot_filter_ready.clone()),
            ("failed", self.labels.state_failed.clone()),
        ];
        let mut row = h_flex().gap(px(8.)).flex_wrap();
        for (id, label) in filters {
            let selected = self.shot_filter.as_ref() == id;
            let pick = id.to_string();
            row = row.child(
                filter_chip(
                    SharedString::from(format!("studio-shot-filter-{id}")),
                    label,
                    selected,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        this.shot_filter = pick.clone().into();
                        cx.notify();
                    },
                )),
            );
        }
        row
    }

    fn shot_pick_actions(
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

    fn batch_bind_panel(&self, cx: &Context<'_, Self>) -> Div {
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
            true,
            cx,
            StudioAction::BatchBind,
        ))
    }

    fn batch_bind_ops(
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
        let mut list = v_flex().w(px(112.)).flex_none().gap(px(12.));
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
            let pick = id.clone();
            let on = self.shot_picks.contains(&id);
            list = list.child(
                filter_chip(
                    SharedString::from(format!("shot-pick-{id}")),
                    self.labels.export_pick.clone(),
                    on,
                    &self.theme,
                )
                .on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| {
                        if !this.shot_picks.insert(pick.clone()) {
                            this.shot_picks.remove(&pick);
                        }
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
        if let Some(image) = primary_take(segment)
            .and_then(|take| take.poster_rel.as_deref())
            .and_then(|rel| self.cached(rel))
        {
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
        } else if segment.state.as_ref() == "failed" {
            frame = frame.child(self.media_caption(
                format!("shot-thumb-fail-{id}"),
                self.labels.fail_video.clone(),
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
            return v_flex().w(px(340.)).flex_none();
        };
        let id = segment.id.to_string();
        let mut column = v_flex()
            .w(px(340.))
            .flex_none()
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
            column = column.child(editor.clone());
        }
        column = column.child(self.field_block(
            self.labels.duration.clone(),
            "studio-shot-duration",
            self.duration_field.clone(),
        ));
        let save_id = id.clone();
        let prompt_id = id.clone();
        column = column.child(
            h_flex()
                .gap(px(8.))
                .flex_wrap()
                .child(
                    Button::new(
                        SharedString::from(format!("shot-save-{save_id}")),
                        self.labels.save_shot.clone(),
                    )
                    .theme(self.theme)
                    .on_click(cx.listener(
                        move |_this, _: &ClickEvent, _, cx| {
                            cx.emit(StudioAction::SaveShot(save_id.clone()));
                        },
                    )),
                )
                .child(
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
        );
        if !segment.error.is_empty() {
            column = column.child(self.fail_block(
                format!("shot-error-{id}"),
                self.human_card_error(&segment.error, false),
                segment.error.clone(),
                cx,
            ));
        }
        column.child(self.shot_refs(segment, cx))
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
            .child(self.monitor_poster(segment, &id, cx))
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
        }
        if !segment.takes.is_empty() {
            let mut takes = h_flex().w_full().gap(px(8.)).flex_wrap();
            for (index, take) in segment.takes.iter().enumerate() {
                takes = takes.child(self.take_row(take, index, cx));
            }
            column = column.child(takes);
        }
        let busy = is_busy(&segment.state);
        let mut generate = Button::new(
            SharedString::from(format!("video-{id}")),
            if busy {
                self.labels.state_shooting.clone()
            } else {
                self.labels.generate_video.clone()
            },
        )
        .disabled(busy)
        .theme(self.theme)
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::GenerateVideo(id.clone()));
        }));
        if !self.batch_ready && !busy {
            generate = generate.primary();
        }
        column.child(generate)
    }

    fn monitor_poster(
        &self,
        segment: &SegmentCard,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let busy = is_busy(&segment.state);
        let failed = segment.state.as_ref() == "failed";
        let playable = primary_take(segment);
        let has_image = playable
            .and_then(|take| take.poster_rel.as_deref())
            .is_some_and(|rel| self.cached(rel).is_some());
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
        if let Some(image) = playable
            .and_then(|take| take.poster_rel.as_deref())
            .and_then(|rel| self.cached(rel))
        {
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
        } else if playable.is_some() {
            frame = frame.child(
                h_flex()
                    .absolute()
                    .inset_0()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.))
                            .py(px(8.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.scrim())
                            .child(
                                Text::new(
                                    TextRole::Body,
                                    self.labels.play.clone(),
                                )
                                .id(SharedString::from(format!(
                                    "shot-play-{id}"
                                )))
                                .theme(self.theme),
                            ),
                    ),
            );
        }
        let Some(take) = playable.filter(|_| !busy) else {
            return frame.into_any_element();
        };
        let media = take.media_rel.clone();
        interactive(
            SharedString::from(format!("shot-monitor-{id}")),
            self.labels.play.to_string(),
            &self.theme,
        )
        .w_full()
        .cursor_pointer()
        .child(frame)
        .on_click(cx.listener(move |_this, _: &ClickEvent, _, cx| {
            cx.emit(StudioAction::Play(media.clone()));
        }))
        .into_any_element()
    }

    fn take_row(
        &self,
        take: &crate::model::TakeCard,
        index: usize,
        cx: &Context<'_, Self>,
    ) -> Div {
        let take_id = take.id.to_string();
        let media = take.media_rel.clone();
        let play_media = media.clone();
        let number = index.saturating_add(1);
        let mut poster = div()
            .w(px(120.))
            .h(px(160.))
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.canvas())
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) =
            take.poster_rel.as_deref().and_then(|rel| self.cached(rel))
        {
            poster = poster.child(
                gpui::img(image)
                    .w(px(120.))
                    .h(px(160.))
                    .object_fit(gpui::ObjectFit::Cover),
            );
        } else {
            poster = poster.child(
                Text::new(TextRole::Caption, self.labels.play.clone())
                    .id(SharedString::from(format!("take-poster-{take_id}")))
                    .theme(self.theme),
            );
        }
        let mut actions = h_flex().gap(px(6.)).flex_none();
        if !take.primary {
            let adopt_id = take_id.clone();
            let delete_id = take_id.clone();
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
            actions = actions.child(
                Button::new(
                    SharedString::from(format!("take-del-{take_id}")),
                    self.labels.delete_take.clone(),
                )
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(
                    move |_this, _: &ClickEvent, _, cx| {
                        cx.emit(StudioAction::DeleteTake(delete_id.clone()));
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
        v_flex()
            .w(px(128.))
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
            .child(
                h_flex()
                    .items_center()
                    .gap(px(8.))
                    .child(mark)
                    .child(actions),
            )
    }

    fn export_step(&self, cx: &Context<'_, Self>) -> gpui::AnyElement {
        if self.snapshot.segments.is_empty() {
            return self.step_block(
                "studio-export-block",
                self.labels.board_first.clone(),
                self.labels.goto_video.clone(),
                StudioStep::Video,
                cx,
            );
        }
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
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .flex_wrap()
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
                            ))
                            .child(self.action_button(
                                "studio-mark-complete",
                                if self.snapshot.status.as_ref() == "completed"
                                {
                                    self.labels.mark_active.clone()
                                } else {
                                    self.labels.mark_complete.clone()
                                },
                                false,
                                cx,
                                StudioAction::MarkComplete,
                            ))
                            .child(self.action_button(
                                "studio-export",
                                self.labels.export_run.clone(),
                                true,
                                cx,
                                StudioAction::Export,
                            )),
                    ),
            )
            .child(self.export_picks(cx));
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

    fn asset_task(&self, asset_id: &str) -> Option<&crate::model::TaskCard> {
        self.snapshot
            .tasks
            .iter()
            .rev()
            .find(|task| task.asset_id.as_ref() == asset_id)
    }

    fn segment_task(
        &self,
        segment_id: &str,
    ) -> Option<&crate::model::TaskCard> {
        self.snapshot
            .tasks
            .iter()
            .rev()
            .find(|task| task.segment_id.as_ref() == segment_id)
    }

    fn task_actions(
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

    fn step_block(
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

    fn export_picks(&self, cx: &Context<'_, Self>) -> Div {
        let ready = self.ready_shot_ids();
        let selected = self.export_ids();
        let mut column = v_flex().w_full().gap(px(8.)).child(
            Text::new(TextRole::Caption, self.labels.export_pick.clone())
                .id("studio-export-pick")
                .theme(self.theme),
        );
        let mut actions = h_flex().gap(px(8.)).flex_wrap();
        actions = actions.child(
            Button::new("studio-export-all", self.labels.select_ready.clone())
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.export_picks = None;
                    cx.notify();
                })),
        );
        actions = actions.child(
            Button::new("studio-export-clear", self.labels.clear_pick.clone())
                .ghost()
                .size(ControlSize::Small)
                .theme(self.theme)
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.export_picks = Some(HashSet::new());
                    cx.notify();
                })),
        );
        column = column.child(actions);
        let mut chips = h_flex().gap(px(8.)).flex_wrap();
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

    fn shot_refs(&self, segment: &SegmentCard, cx: &Context<'_, Self>) -> Div {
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
        let mut strip = h_flex().w_full().gap(px(8.)).flex_wrap();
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

    fn ref_card(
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
        let mut card = v_flex()
            .w(px(96.))
            .gap(px(6.))
            .child(self.ref_thumb(bind, &segment_id));
        card = card.child(
            Text::new(TextRole::Caption, badge)
                .id(SharedString::from(format!(
                    "shot-ref-badge-{segment_id}-{bible_id}"
                )))
                .theme(self.theme),
        );
        card = card.child(
            Text::new(TextRole::Meta, bind.name.clone())
                .id(SharedString::from(format!(
                    "shot-ref-name-{segment_id}-{bible_id}"
                )))
                .theme(self.theme)
                .truncate(),
        );
        let mut actions = h_flex().gap(px(4.)).flex_wrap();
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

    fn ref_thumb(&self, bind: &ShotBind, segment_id: &str) -> Div {
        let mut frame = div()
            .w_full()
            .h(px(72.))
            .rounded(self.theme.radius_card())
            .overflow_hidden()
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .justify_center();
        if let Some(rel) = bind.image_rel.as_deref()
            && let Some(image) = self.cached(rel)
        {
            frame = frame.child(
                gpui::img(image)
                    .w_full()
                    .h(px(72.))
                    .object_fit(gpui::ObjectFit::Cover),
            );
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

    fn ref_picker(&self, segment: &SegmentCard, cx: &Context<'_, Self>) -> Div {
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

    fn suggested_assets<'a>(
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
        self.images.get(rel).map(|cached| Arc::clone(&cached.image))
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
            "unknown"
            | "unknown_submit"
            | "submission_unknown"
            | "the submit response was not stored" => {
                self.labels.unknown_submit.to_string()
            }
            "auth" => self.labels.fault_auth.to_string(),
            "cancelled" => self.labels.fault_cancelled.to_string(),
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

    fn player_modal(&self, cx: &Context<'_, Self>) -> Option<gpui::AnyElement> {
        let player = self.player.as_ref()?;
        let frame = player.decoded.get(&player.index).cloned().or_else(|| {
            self.snapshot.segments.iter().find_map(|segment| {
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
        });
        let mut body = v_flex().w_full().gap(px(12.)).items_center();
        if let Some(image) = frame {
            body = body.child(
                gpui::img(image)
                    .w_full()
                    .max_h(px(640.))
                    .object_fit(gpui::ObjectFit::Contain),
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
        } else {
            let label = if player.playing {
                self.labels.pause.clone()
            } else {
                self.labels.play.clone()
            };
            body = body.child(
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
        Some(
            ModalShell::new("studio-player", self.labels.close_preview.clone())
                .title(self.labels.preview_video.clone())
                .size(ModalSize::Large)
                .close_button(
                    self.labels.close_preview.clone(),
                    cx.listener(|this, _, _, cx| {
                        this.player = None;
                        cx.notify();
                    }),
                )
                .body(body)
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
        "queued"
            | "submitting"
            | "polling"
            | "running"
            | "downloading"
            | "saving"
    )
}

fn stage_progress(state: &str) -> f32 {
    match state {
        "queued" => 0.08,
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

const SAMPLE_STORY: &str = "暴雨夜的旧城区霓虹闪烁。私家侦探林深站在“白噪音”咖啡馆屋檐下，手里捏着一枚停在十一点零五分的怀表。一辆黑色轿车悄然停在积水路边，身穿米色风衣的苏晚撑着黑伞走下车，将一封印有暗金鸢尾花火漆的信封递到林深面前。“三年前那场美术馆失火案，监控里最后出现的人根本不是馆长。”苏晚声音很轻，却带着不容置疑的冷静。林深垂眸看着信封里露出的半张旧底片，瞳孔微缩——照片背影里的人，正戴着与他手中一模一样的怀表。";

struct CachedImage {
    stamp: u64,
    image: Arc<RenderImage>,
}

const PLAYER_WINDOW: usize = 12;

struct PlayerState {
    rel: String,
    clips: Vec<Arc<[u8]>>,
    decoded: HashMap<usize, Arc<RenderImage>>,
    index: usize,
    playing: bool,
    loading: bool,
    failed: bool,
    decoding: bool,
    ticking: bool,
    generation: u64,
}

fn player_decode_jobs(player: &PlayerState) -> Vec<(usize, Arc<[u8]>)> {
    let len = player.clips.len();
    if len == 0 {
        return Vec::new();
    }
    let mut jobs = Vec::new();
    for offset in 0..PLAYER_WINDOW.min(len) {
        let index = (player.index + offset) % len;
        if !player.decoded.contains_key(&index) {
            jobs.push((index, Arc::clone(&player.clips[index])));
        }
    }
    jobs
}

fn primary_take(segment: &SegmentCard) -> Option<&crate::model::TakeCard> {
    segment
        .takes
        .iter()
        .find(|take| take.primary)
        .or_else(|| segment.takes.first())
}

fn merge_images(
    cache: &mut HashMap<String, CachedImage>,
    root: &str,
    snapshot: &StudioSnapshot,
) {
    let mut needed = HashSet::new();
    let mut rels = Vec::new();
    for asset in &snapshot.assets {
        if let Some(rel) = asset.image_rel.clone() {
            rels.push(rel);
        }
        for styling in &asset.stylings {
            if let Some(rel) = styling.image_rel.clone() {
                rels.push(rel);
            }
        }
    }
    for segment in &snapshot.segments {
        for bind in &segment.binds {
            if let Some(rel) = bind.image_rel.clone() {
                rels.push(rel);
            }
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
        needed.insert(rel.clone());
        let path = PathBuf::from(root).join(&rel);
        let stamp = file_stamp(&path);
        if cache
            .get(&rel)
            .is_some_and(|cached| cached.stamp == stamp && stamp != 0)
        {
            continue;
        }
        let Ok(bytes) = flowy_core::fs::read(&path) else {
            cache.remove(&rel);
            continue;
        };
        if let Some(image) = decode_image(&bytes) {
            cache.insert(rel, CachedImage { stamp, image });
        }
    }
    cache.retain(|rel, _| needed.contains(rel));
}

fn file_stamp(path: &PathBuf) -> u64 {
    let Ok(meta) = flowy_core::fs::metadata(path) else {
        return 0;
    };
    let modified = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |duration| duration.as_millis());
    let stamp = u64::try_from(modified).unwrap_or(u64::MAX);
    stamp ^ meta.len()
}
