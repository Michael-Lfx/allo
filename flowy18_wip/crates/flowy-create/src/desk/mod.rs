//! The studio view. Buttons emit [`StudioAction`]; the host performs them.
//!
//! View pieces live in child modules. This file keeps state, events, and the
//! image cache.

mod assets;
mod chrome;
mod episode;
mod export;
mod inspector;
mod prefs;
mod project;
mod script;
mod shelf;
mod video;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use flowy_manuscript::{ManuscriptEditor, ManuscriptLabels};
use flowy_ui::prelude::*;
use flowy_ui::{InteractiveDiv, ResolvedTheme, UiContext, interactive};
use gpui::{
    App, AppContext as _, ClickEvent, Context, Div, Entity, EventEmitter,
    FocusHandle, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, RenderImage, Rgba, SharedString, StatefulInteractiveElement,
    Styled, Window, div, prelude::FluentBuilder, px,
};
use gpui_kit::base::input::InputState;

use crate::decode::{decode_image, decode_preview};
use crate::model::{
    AssetCard, ModelChoice, SegmentCard, StudioAction, StudioLabels,
    StudioPlace, StudioSnapshot, StudioStep,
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
    create_open: bool,
    inspector_open: bool,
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
            create_open: false,
            inspector_open: false,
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
        if self.player.as_ref().is_some_and(|player| player.inline)
            && (self.snapshot.place != StudioPlace::Episode
                || self.snapshot.step != StudioStep::Video)
        {
            self.player = None;
        }
        if self.editor_generation != generation {
            self.editor_generation = generation;
            let labels = self.manuscript_labels();
            self.editor = Some(cx.new(|cx| {
                let mut editor = ManuscriptEditor::new(
                    script,
                    Vec::new(),
                    labels.clone(),
                    self.theme,
                    window,
                    cx,
                );
                editor.set_compact(true);
                editor
            }));
            self.raw_editor = Some(cx.new(|cx| {
                let mut editor = ManuscriptEditor::new(
                    raw,
                    Vec::new(),
                    labels,
                    self.theme,
                    window,
                    cx,
                );
                editor.set_compact(true);
                editor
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
        let inline = self.snapshot.place == StudioPlace::Episode
            && self.snapshot.step == StudioStep::Video;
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
            inline,
            generation: self.player_generation().saturating_add(1),
        });
        cx.notify();
    }

    fn toggle_inline_playback(&mut self, rel: &str) -> bool {
        let Some(player) = self.player.as_mut() else {
            return false;
        };
        if !player.inline || player.rel != rel || player.failed {
            return false;
        }
        player.playing = !player.playing;
        true
    }

    fn inline_player_frame(&self, rel: &str) -> Option<Arc<RenderImage>> {
        let player = self.player.as_ref()?;
        if !player.inline || player.rel != rel {
            return None;
        }
        player.decoded.get(&player.index).cloned()
    }

    fn inline_player_status(&self, rel: &str) -> Option<(bool, bool, bool)> {
        let player = self.player.as_ref()?;
        if !player.inline || player.rel != rel {
            return None;
        }
        Some((player.loading, player.failed, player.playing))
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
                    .timer(std::time::Duration::from_millis(42))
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
            reading: self.labels.read.to_string(),
            editing: self.labels.edit.to_string(),
            outline: self.labels.outline.to_string(),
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
            let mut editor = ManuscriptEditor::new(
                prompt,
                Vec::new(),
                labels,
                self.theme,
                window,
                cx,
            );
            editor.set_compact(true);
            editor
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
            let mut editor = ManuscriptEditor::new(
                prompt,
                Vec::new(),
                labels,
                self.theme,
                window,
                cx,
            );
            editor.set_compact(true);
            editor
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
            StudioPlace::Episode => self.episode(window, cx),
        };
        let menu = self.model_popover(window, cx);
        let preview = self.preview_modal(cx);
        let player = self.player_modal(cx);
        let create = self.create_modal(window, cx);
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
            .children(create)
    }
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
    let soft = theme.hover_bg();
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
    inline: bool,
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
    for film in &snapshot.films {
        if let Some(rel) = film.poster_rel.clone() {
            rels.push(rel);
        }
    }
    for rel in rels {
        needed.insert(rel.clone());
        let path = PathBuf::from(root).join(&rel);
        load_cached(cache, &rel, &path);
    }
    for project in &snapshot.projects {
        if project.cover.is_empty() {
            continue;
        }
        needed.insert(project.cover.clone());
        load_cached(
            cache,
            &project.cover,
            std::path::Path::new(&project.cover),
        );
    }
    for episode in &snapshot.episodes {
        if episode.poster.is_empty() {
            continue;
        }
        needed.insert(episode.poster.clone());
        load_cached(
            cache,
            &episode.poster,
            std::path::Path::new(&episode.poster),
        );
    }
    cache.retain(|rel, _| needed.contains(rel));
}

fn load_cached(
    cache: &mut HashMap<String, CachedImage>,
    key: &str,
    path: &std::path::Path,
) {
    let stamp = file_stamp(path);
    if cache
        .get(key)
        .is_some_and(|cached| cached.stamp == stamp && stamp != 0)
    {
        return;
    }
    let Ok(bytes) = flowy_core::fs::read(path) else {
        cache.remove(key);
        return;
    };
    if let Some(image) = decode_image(&bytes) {
        cache.insert(key.to_string(), CachedImage { stamp, image });
    }
}

fn file_stamp(path: &std::path::Path) -> u64 {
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
