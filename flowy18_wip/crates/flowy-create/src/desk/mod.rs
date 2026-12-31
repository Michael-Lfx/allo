//! Video desk view. Buttons emit [`VideoAction`].

mod canvas;
mod clip;
mod home;
mod tv;
mod workspace;

use std::collections::HashMap;
use std::sync::Arc;

use flowy_ui::{InteractiveDiv, ResolvedTheme, UiContext, interactive};
use gpui::{
    App, Context, Entity, EventEmitter, FocusHandle, IntoElement,
    ParentElement, Render, RenderImage, Styled, Subscription, Window, div,
    prelude::*, px,
};
use gpui_kit::base::input::{InputState, TextareaState};

use crate::decode::decode_preview;
use crate::look_covers::look_cover_bytes;
use crate::looks::LOOK_PRESETS;
use crate::model::{VideoAction, VideoLabels, VideoPlace, VideoSnapshot};

pub struct VideoDesk {
    pub(crate) snapshot: VideoSnapshot,
    pub(crate) labels: VideoLabels,
    pub(crate) theme: ResolvedTheme,
    pub(crate) ui: UiContext,
    pub(crate) focus: FocusHandle,
    pub(crate) draft: Entity<TextareaState>,
    pub(crate) title: Entity<InputState>,
    pub(crate) prompt: Entity<TextareaState>,
    pub(crate) look_query: Entity<InputState>,
    pub(crate) skill_query: Entity<InputState>,
    pub(crate) tv_query: Entity<InputState>,
    pub(crate) recent_query: Entity<InputState>,
    pub(crate) skill_name: Entity<InputState>,
    pub(crate) skill_body: Entity<TextareaState>,
    pub(crate) brief: Entity<TextareaState>,
    pub(crate) images: HashMap<String, Arc<RenderImage>>,
    pub(crate) canvas_zoom: f32,
    pub(crate) canvas_x: f32,
    pub(crate) canvas_y: f32,
    pub(crate) canvas_focus: bool,
    pub(crate) canvas_drag: Option<(f32, f32)>,
    pub(crate) canvas_node: Option<String>,
    pub(crate) canvas_nodes: HashMap<String, (f32, f32)>,
    pub(crate) rail_drag: Option<(f32, f32)>,
    draft_epoch: u64,
    prompt_epoch: u64,
    synced_session: String,
    synced_shot: i32,
    pub(crate) prefs_open: bool,
    pub(crate) mode_open: bool,
    pub(crate) workflow_open: bool,
    pub(crate) look_open: bool,
    pub(crate) skill_open: bool,
    pub(crate) model_menu: Option<&'static str>,
    pub(crate) look_category: &'static str,
    pub(crate) skill_create_open: bool,
    pub(crate) carousel_index: usize,
    #[expect(dead_code, reason = "keeps the overlay close subscription alive")]
    overlay_sub: Option<Subscription>,
    query_subs: Vec<Subscription>,
}

impl std::fmt::Debug for VideoDesk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoDesk")
            .field("place", &self.snapshot.place)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<VideoAction> for VideoDesk {}

#[derive(Clone, Copy)]
enum ComposerMenu {
    Mode,
    Prefs,
    Workflow,
    Skill,
    Look,
}

impl VideoDesk {
    pub fn new(
        labels: VideoLabels,
        theme: ResolvedTheme,
        ui: UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let overlays = ui.overlays.clone();
        let mut desk = Self {
            snapshot: VideoSnapshot::default(),
            labels,
            theme,
            ui,
            focus: cx.focus_handle(),
            draft: cx.new(|cx| TextareaState::new(window, cx)),
            title: cx.new(|cx| InputState::new(window, cx)),
            prompt: cx.new(|cx| TextareaState::new(window, cx)),
            look_query: cx.new(|cx| InputState::new(window, cx)),
            skill_query: cx.new(|cx| InputState::new(window, cx)),
            tv_query: cx.new(|cx| InputState::new(window, cx)),
            recent_query: cx.new(|cx| InputState::new(window, cx)),
            skill_name: cx.new(|cx| InputState::new(window, cx)),
            skill_body: cx.new(|cx| TextareaState::new(window, cx)),
            brief: cx.new(|cx| TextareaState::new(window, cx)),
            images: HashMap::new(),
            canvas_zoom: 1.0,
            canvas_x: 0.0,
            canvas_y: 0.0,
            canvas_focus: false,
            canvas_drag: None,
            canvas_node: None,
            canvas_nodes: HashMap::new(),
            rail_drag: None,
            draft_epoch: 0,
            prompt_epoch: 0,
            synced_session: String::new(),
            synced_shot: 0,
            prefs_open: false,
            mode_open: false,
            workflow_open: false,
            look_open: false,
            skill_open: false,
            model_menu: None,
            look_category: "all",
            skill_create_open: false,
            carousel_index: 0,
            overlay_sub: Some(cx.subscribe(
                &overlays,
                |desk, _, event: &flowy_ui::OverlayEvent, cx| {
                    let flowy_ui::OverlayEvent::CloseRequested {
                        scope, ..
                    } = event;
                    if scope.as_ref().starts_with("video-") {
                        desk.close_menus(cx);
                    }
                },
            )),
            query_subs: Vec::new(),
        };
        desk.query_subs
            .push(cx.observe(&desk.look_query, |_, _, cx| {
                cx.notify();
            }));
        desk.query_subs
            .push(cx.observe(&desk.skill_query, |desk, _, cx| {
                cx.notify();
                if desk.snapshot.skill_tab == "hub" {
                    cx.emit(VideoAction::RefreshSkillHub);
                }
            }));
        desk.query_subs
            .push(cx.observe(&desk.tv_query, |desk, _, cx| {
                cx.notify();
                cx.emit(VideoAction::SetTvQuery(desk.tv_query_text(cx)));
            }));
        desk.query_subs
            .push(cx.observe(&desk.recent_query, |_, _, cx| {
                cx.notify();
            }));
        desk
    }

    #[must_use]
    pub fn popup_scope(&self) -> Option<&'static str> {
        if let Some(kind) = self.model_menu {
            Some(match kind {
                "llm" => "video-llm-menu",
                "image" => "video-image-menu",
                _ => "video-video-menu",
            })
        } else if self.mode_open {
            Some("video-mode-menu")
        } else if self.prefs_open {
            Some("video-prefs-menu")
        } else if self.workflow_open {
            Some("video-workflow-menu")
        } else if self.skill_create_open {
            Some("video-skill-create")
        } else if self.skill_open {
            Some("video-skill-menu")
        } else if self.look_open {
            Some("video-look-menu")
        } else {
            None
        }
    }

    pub fn advance_carousel(&mut self, cx: &mut Context<'_, Self>) {
        self.carousel_index = self.carousel_index.saturating_add(1);
        cx.notify();
    }

    pub fn open_prefs(&mut self, cx: &mut Context<'_, Self>) {
        self.prefs_open = true;
        self.mode_open = false;
        self.workflow_open = false;
        self.look_open = false;
        self.skill_open = false;
        self.model_menu = None;
        cx.notify();
    }

    pub fn close_menus(&mut self, cx: &mut Context<'_, Self>) {
        if self.mode_open
            || self.prefs_open
            || self.workflow_open
            || self.skill_open
            || self.look_open
            || self.skill_create_open
            || self.model_menu.is_some()
        {
            self.mode_open = false;
            self.prefs_open = false;
            self.workflow_open = false;
            self.skill_open = false;
            self.look_open = false;
            self.skill_create_open = false;
            self.model_menu = None;
            cx.notify();
        }
    }

    fn toggle_menu(&mut self, menu: ComposerMenu, cx: &mut Context<'_, Self>) {
        let opening = match menu {
            ComposerMenu::Mode => !self.mode_open,
            ComposerMenu::Prefs => !self.prefs_open,
            ComposerMenu::Workflow => !self.workflow_open,
            ComposerMenu::Skill => !self.skill_open,
            ComposerMenu::Look => !self.look_open,
        };
        self.mode_open = opening && matches!(menu, ComposerMenu::Mode);
        self.prefs_open = opening && matches!(menu, ComposerMenu::Prefs);
        self.workflow_open = opening && matches!(menu, ComposerMenu::Workflow);
        self.skill_open = opening && matches!(menu, ComposerMenu::Skill);
        self.look_open = opening && matches!(menu, ComposerMenu::Look);
        if self.look_open {
            self.look_category = "all";
        }
        self.skill_create_open = false;
        self.model_menu = None;
        cx.notify();
    }

    fn toggle_model_menu(
        &mut self,
        kind: &'static str,
        cx: &mut Context<'_, Self>,
    ) {
        self.model_menu = if self.model_menu == Some(kind) {
            None
        } else {
            Some(kind)
        };
        self.prefs_open = true;
        cx.notify();
    }

    pub fn set_labels(&mut self, labels: VideoLabels) {
        self.labels = labels;
    }

    pub const fn set_theme(&mut self, theme: ResolvedTheme) {
        self.theme = theme;
    }

    pub fn set_ui(&mut self, ui: UiContext) {
        self.ui = ui;
    }

    pub fn set_snapshot(
        &mut self,
        snapshot: VideoSnapshot,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if snapshot.draft_epoch != self.draft_epoch {
            self.draft.update(cx, |state, cx| {
                state.set_value(snapshot.draft.clone(), window, cx);
            });
            self.draft_epoch = snapshot.draft_epoch;
        }
        if let Some(workspace) = &snapshot.workspace {
            if workspace.id != self.synced_session {
                self.title.update(cx, |state, cx| {
                    state.set_value(workspace.title.clone(), window, cx);
                });
                self.brief.update(cx, |state, cx| {
                    state.set_value(workspace.brief.clone(), window, cx);
                });
                self.synced_session.clone_from(&workspace.id);
                self.synced_shot = 0;
            }
            let shot_changed = workspace.selected_shot != self.synced_shot;
            let prompt_changed = snapshot.prompt_epoch != self.prompt_epoch;
            if (shot_changed || prompt_changed)
                && let Some(shot) = workspace
                    .shots
                    .iter()
                    .find(|shot| shot.idx == workspace.selected_shot)
            {
                self.prompt.update(cx, |state, cx| {
                    state.set_value(shot.prompt.clone(), window, cx);
                });
                if workspace.selected_shot != self.synced_shot {
                    self.canvas_nodes.clear();
                    self.canvas_node = None;
                }
                self.synced_shot = workspace.selected_shot;
            }
            self.prompt_epoch = snapshot.prompt_epoch;
        } else {
            self.synced_session.clear();
            self.synced_shot = 0;
        }
        self.cache_images(&snapshot);
        self.snapshot = snapshot;
        cx.notify();
    }

    /// Copies a background refresh onto the visible desk.
    ///
    /// The shell only calls [`Self::set_snapshot`] while it is rendering.
    /// TV and campaign fetches finish later, so they have to notify this
    /// entity themselves or the plaza stays on the first empty frame.
    pub fn sync_background(
        &mut self,
        mut snapshot: VideoSnapshot,
        cx: &mut Context<'_, Self>,
    ) {
        snapshot.draft_epoch = self.draft_epoch;
        snapshot.prompt_epoch = self.prompt_epoch;
        self.cache_images(&snapshot);
        self.snapshot = snapshot;
        cx.notify();
    }

    pub fn draft_text(&self, cx: &App) -> String {
        self.draft.read(cx).value().to_string()
    }

    pub fn prompt_text(&self, cx: &App) -> String {
        self.prompt.read(cx).value().to_string()
    }

    pub fn look_query_text(&self, cx: &App) -> String {
        self.look_query.read(cx).value().to_string()
    }

    pub fn skill_query_text(&self, cx: &App) -> String {
        self.skill_query.read(cx).value().to_string()
    }

    pub fn tv_query_text(&self, cx: &App) -> String {
        self.tv_query.read(cx).value().to_string()
    }

    pub fn recent_query_text(&self, cx: &App) -> String {
        self.recent_query.read(cx).value().to_string()
    }

    pub fn skill_name_text(&self, cx: &App) -> String {
        self.skill_name.read(cx).value().to_string()
    }

    pub fn skill_body_text(&self, cx: &App) -> String {
        self.skill_body.read(cx).value().to_string()
    }

    pub fn brief_text(&self, cx: &App) -> String {
        self.brief.read(cx).value().to_string()
    }

    fn cache_images(&mut self, snapshot: &VideoSnapshot) {
        let mut paths = snapshot.references.clone();
        paths.extend(snapshot.recent.iter().map(|card| card.cover.clone()));
        paths.extend(snapshot.tv.iter().map(|card| card.cover.clone()));
        paths
            .extend(snapshot.tv_featured.iter().map(|card| card.cover.clone()));
        if !snapshot.campaign_cover.is_empty() {
            paths.push(snapshot.campaign_cover.clone());
        }
        paths.extend(snapshot.campaigns.iter().map(|card| card.poster.clone()));
        paths.extend(
            snapshot
                .campaign_list
                .iter()
                .map(|card| card.poster.clone()),
        );
        paths.extend(
            snapshot
                .campaign_winners
                .iter()
                .chain(snapshot.campaign_entries.iter())
                .map(|card| card.cover.clone()),
        );
        if let Some(clip) = &snapshot.clip {
            paths.extend(clip.references.iter().cloned());
        }
        if let Some(detail) = &snapshot.tv_detail {
            paths.push(detail.cover.clone());
        }
        if let Some(workspace) = &snapshot.workspace {
            paths.push(workspace.cover.clone());
            paths.extend(workspace.shots.iter().map(|shot| shot.image.clone()));
            paths.extend(
                workspace
                    .shots
                    .iter()
                    .flat_map(|shot| shot.refs.iter().cloned()),
            );
        }
        if !snapshot.player_frame.is_empty() {
            paths.push(snapshot.player_frame.clone());
        }
        self.seed_look_covers();
        self.images.retain(|key, _| {
            key.starts_with("look:")
                || !key.contains("frame-")
                || key == &snapshot.player_frame
        });
        for path in paths {
            if path.is_empty()
                || path.starts_with("http://")
                || path.starts_with("https://")
                || self.images.contains_key(&path)
            {
                continue;
            }
            if let Ok(bytes) = flowy_core::fs::read(&path)
                && let Some(image) = decode_preview(&bytes)
            {
                self.images.insert(path, image);
            }
        }
    }

    fn seed_look_covers(&mut self) {
        for preset in LOOK_PRESETS {
            let key = format!("look:{}", preset.key);
            if self.images.contains_key(&key) {
                continue;
            }
            if let Some(bytes) = look_cover_bytes(preset.key)
                && let Some(image) = decode_preview(bytes)
            {
                self.images.insert(key, image);
            }
        }
    }

    pub(crate) fn card(
        &self,
        id: impl Into<gpui::ElementId>,
        label: impl Into<gpui::SharedString>,
    ) -> InteractiveDiv {
        interactive(id, label, &self.theme)
    }

    fn handle_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        cx: &mut Context<'_, Self>,
    ) {
        let key = event.keystroke.key.as_str();
        match key {
            "space" | "k" => cx.emit(VideoAction::PlayPause),
            "m" => cx.emit(VideoAction::ToggleMute),
            "left" => {
                let next =
                    self.snapshot.player_position_ms.saturating_sub(5_000);
                cx.emit(VideoAction::Seek(next));
            }
            "right" => {
                let next =
                    self.snapshot.player_position_ms.saturating_add(5_000);
                cx.emit(VideoAction::Seek(next));
            }
            "f" => cx.emit(VideoAction::ToggleFullscreen),
            "escape" => {
                if self.popup_scope().is_some() {
                    self.close_menus(cx);
                } else if self.snapshot.player_fullscreen {
                    cx.emit(VideoAction::ToggleFullscreen);
                } else if self.snapshot.tv_detail.is_some() {
                    cx.emit(VideoAction::CloseTv);
                }
            }
            "/" if self.snapshot.place == VideoPlace::Home
                && self.snapshot.mode == crate::model::VideoMode::Drama
                && {
                    let draft = self.draft_text(cx);
                    draft.is_empty()
                        || draft.ends_with(' ')
                        || draft.ends_with('\n')
                        || draft.ends_with('/')
                } =>
            {
                self.workflow_open = true;
                self.mode_open = false;
                self.prefs_open = false;
                self.look_open = false;
                self.skill_open = false;
                self.model_menu = None;
                cx.notify();
            }
            "@" if self.snapshot.place == VideoPlace::Home
                && !self.snapshot.references.is_empty() =>
            {
                self.snapshot.mention_open = true;
                cx.notify();
            }
            "backspace"
                if self.snapshot.place == VideoPlace::Home
                    && self.draft_text(cx).is_empty()
                    && !self.snapshot.skill_ids.is_empty() =>
            {
                cx.emit(VideoAction::PopSkill);
            }
            "enter"
                if self.snapshot.place == VideoPlace::Home
                    && (event.keystroke.modifiers.control
                        || event.keystroke.modifiers.platform) =>
            {
                cx.emit(VideoAction::PersistDraft(self.draft_text(cx)));
                cx.emit(VideoAction::Submit);
            }
            _ => {}
        }
    }
}

impl Render for VideoDesk {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let body = match self.snapshot.place {
            VideoPlace::Home => self.render_home(window, cx).into_any_element(),
            VideoPlace::Clip => self.render_clip(cx).into_any_element(),
            VideoPlace::Workspace => {
                self.render_workspace(cx).into_any_element()
            }
            VideoPlace::Campaign => self.render_campaign(cx).into_any_element(),
        };
        div()
            .id("video-desk")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .h_full()
            .bg(self.theme.canvas())
            .on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, _, cx| {
                    this.handle_key(event, cx);
                },
            ))
            .child(body)
    }
}

pub fn fitted_image(
    image: std::sync::Arc<gpui::RenderImage>,
    width: f32,
    height: f32,
) -> gpui::AnyElement {
    let width = width.max(1.);
    let height = height.max(1.);
    gpui::canvas(
        move |_, _, _| image,
        move |bounds, image, window, _| {
            if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
                return;
            }
            let image_bounds =
                gpui::ObjectFit::Cover.get_bounds(bounds, image.size(0));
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
    .flex_none()
    .overflow_hidden()
    .into_any_element()
}
