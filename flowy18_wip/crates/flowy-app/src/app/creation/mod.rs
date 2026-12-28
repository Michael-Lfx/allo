//! Creation section host.
//!
//! The view lives in `flowy-create`. This module owns the studio file, enqueues
//! work, and resumes it on a background timer. It does not submit a paid
//! request on the UI thread.

mod apply;
mod ask;
mod pump;

use std::path::PathBuf;

use flowy_create::{
    StudioAction, StudioDesk, StudioLabels, StudioPlace, StudioSnapshot,
    StudioStep,
};
use flowy_creation::OpusLibraryEntry;
use flowy_i18n::I18n;
use flowy_ui::ResolvedTheme;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Subscription,
    Window, prelude::*,
};

use super::runtime::background_worker::spawn_one_shot;
use apply::{
    add_asset, add_styling, asset_cards, batch_bind, board_payload, cancel,
    create_project, enqueue_batch, enqueue_video, ensure_episode,
    episode_cards, film_cards, find_opus, force_task, insert_mention,
    insert_voice, keep_snapshot, missing_ffmpeg, open_store, playable,
    project_cards, queue_film, read_script, recover_task, restore_snapshot,
    retry_failed_videos, retry_shot_video, save_asset_notes,
    save_picture_prompt, save_raw, save_script, save_shot, save_styling_look,
    segment_cards, set_status, skip_rewrite, snapshot_cards, sync_mentions,
    task_cards, toggle_bind, upload_image, upload_voice, write_sidecars,
};
use ask::{StudioJob, StudioRequest, run as run_read};
use pump::{account_snapshot, pump_catalog};

pub(super) enum CreationEvent {
    Continue(String),
    DeleteProject(String),
    /// The studio text menu picked the same cloud tier as the home session.
    SelectTier(flowy_agent::Model),
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "navigation tests still open a fresh home task"
        )
    )]
    Start,
}

pub(super) struct CreationDesk {
    i18n: Option<I18n>,
    catalog: PathBuf,
    opus_id: Option<String>,
    episode_id: Option<String>,
    place: StudioPlace,
    step: StudioStep,
    library: bool,
    burn: bool,
    aspect: String,
    automatic: bool,
    smart_aspect: bool,
    media_kind: String,
    style: String,
    notice: String,
    script_generation: u64,
    signed_in: bool,
    balance: Option<i64>,
    image_model: String,
    image_size: String,
    video_model: String,
    video_resolution: String,
    text_tier: String,
    text_model: String,
    text_endpoint: String,
    image_choices: Vec<pump::CatalogModel>,
    video_choices: Vec<pump::CatalogModel>,
    text_rows: Vec<TierRow>,
    session_tier: u8,
    media_tier: i32,
    dirty: bool,
    shelf_stamp: u64,
    busy: bool,
    read_task: Option<gpui::Task<()>>,
    pump_started: bool,
    view: Option<Entity<StudioDesk>>,
    subscription: Option<Subscription>,
    labels: Option<StudioLabels>,
}

impl EventEmitter<CreationEvent> for CreationDesk {}

impl CreationDesk {
    pub(super) fn new() -> Self {
        Self {
            i18n: None,
            catalog: PathBuf::new(),
            opus_id: None,
            episode_id: None,
            place: StudioPlace::Shelf,
            step: StudioStep::Script,
            library: false,
            burn: false,
            aspect: "9:16".to_string(),
            automatic: false,
            smart_aspect: false,
            media_kind: "video".to_string(),
            style: "ink".to_string(),
            notice: String::new(),
            script_generation: 1,
            signed_in: false,
            balance: None,
            image_model: String::new(),
            image_size: "2K".to_string(),
            video_model: String::new(),
            video_resolution: "720p".to_string(),
            text_tier: "lite".to_string(),
            text_model: String::new(),
            text_endpoint: String::new(),
            image_choices: Vec::new(),
            video_choices: Vec::new(),
            text_rows: Vec::new(),
            session_tier: 0,
            media_tier: 0,
            dirty: true,
            shelf_stamp: 0,
            busy: false,
            read_task: None,
            pump_started: false,
            view: None,
            subscription: None,
            labels: None,
        }
    }

    pub(super) fn needs_locale(&self, i18n: &I18n) -> bool {
        self.i18n
            .as_ref()
            .is_none_or(|current| current.locale() != i18n.locale())
    }

    pub(super) fn install(&mut self, i18n: I18n) {
        self.i18n = Some(i18n);
        self.labels = None;
        self.dirty = true;
    }

    /// Keep the studio text menu on the home session's three cloud tiers.
    pub(super) fn sync_text_tier(
        &mut self,
        selected: flowy_agent::Model,
        models: &[flowy_agent::CatalogModel],
        effective: u8,
    ) {
        let selected = if selected.is_cloud() {
            selected
        } else {
            flowy_agent::Model::Lite
        };
        let rows: Vec<TierRow> = flowy_agent::CLOUD_TIERS
            .iter()
            .map(|spec| {
                let resolved = match flowy_agent::resolve_tier(
                    spec.tier, models, effective,
                ) {
                    flowy_agent::TierResolution::Available(model) => {
                        Some(model)
                    }
                    flowy_agent::TierResolution::Unavailable => None,
                };
                TierRow {
                    tier: spec.tier,
                    locked: flowy_agent::is_locked(
                        spec.tier, effective, resolved,
                    ),
                    unavailable: resolved.is_none(),
                    pro: spec.pro_badge,
                }
            })
            .collect();
        let route = match flowy_agent::resolve_tier(selected, models, effective)
        {
            flowy_agent::TierResolution::Available(model)
                if !flowy_agent::is_locked(
                    selected,
                    effective,
                    Some(model),
                ) && !model.endpoint.trim().is_empty() =>
            {
                (model.id.clone(), model.endpoint.clone())
            }
            _ => (String::new(), String::new()),
        };
        let tier_changed = self.session_tier != effective;
        let changed = tier_changed
            || self.text_tier != tier_key(selected)
            || self.text_model != route.0
            || self.text_endpoint != route.1
            || self.text_rows != rows;
        self.session_tier = effective;
        self.text_tier = tier_key(selected).to_string();
        self.text_model = route.0;
        self.text_endpoint = route.1;
        self.text_rows = rows;
        if tier_changed {
            self.apply_media_access();
            self.image_model = pump::resolve_model(
                &self.image_model,
                &self.image_choices,
                false,
            );
            self.video_model = pump::resolve_model(
                &self.video_model,
                &self.video_choices,
                true,
            );
        }
        if changed {
            self.dirty = true;
        }
    }

    pub(super) fn open_from_library(
        &mut self,
        catalog: PathBuf,
        opus_id: String,
        cx: &Context<'_, Self>,
    ) {
        self.catalog = catalog;
        self.opus_id = Some(opus_id);
        self.episode_id = None;
        self.place = StudioPlace::Project;
        self.library = false;
        self.notice.clear();
        self.dirty = true;
        self.refresh_account(cx);
    }

    pub(super) fn leave_if_open(&mut self, opus_id: &str) {
        if self.opus_id.as_deref() == Some(opus_id) {
            self.place = StudioPlace::Shelf;
            self.opus_id = None;
            self.episode_id = None;
            self.library = false;
        }
        self.dirty = true;
    }

    fn sync_shelf(&mut self, entries: &[OpusLibraryEntry]) {
        let stamp = shelf_stamp(entries);
        if stamp != self.shelf_stamp {
            self.shelf_stamp = stamp;
            self.dirty = true;
        }
        if let Some(id) = self.opus_id.clone()
            && entries
                .iter()
                .any(|entry| entry.opus_id == id && !entry.creation_listed)
        {
            self.place = StudioPlace::Shelf;
            self.opus_id = None;
            self.episode_id = None;
            self.library = false;
            self.dirty = true;
        }
    }

    pub(super) fn show(
        &mut self,
        entries: Vec<OpusLibraryEntry>,
        theme: ResolvedTheme,
        ui: flowy_ui::UiContext,
        catalog: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.catalog = catalog;
        self.ensure_view(theme, ui, window, cx);
        self.ensure_pump(cx);
        self.sync_shelf(&entries);
        if self.dirty {
            if let Some(view) = self.view.clone() {
                let snapshot = self.snapshot(&entries);
                view.update(cx, |desk, cx| {
                    desk.set_snapshot(snapshot, window, cx);
                });
            }
            self.dirty = false;
        }
        self.view.clone().map_or_else(
            || gpui::div().into_any_element(),
            IntoElement::into_any_element,
        )
    }

    pub(super) fn model_menu_scope(
        &self,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        self.view.as_ref().and_then(|view| {
            view.read(cx)
                .model_menu_open()
                .then_some(flowy_create::STUDIO_MODEL_MENU)
        })
    }

    pub(super) fn close_model_menu(&self, cx: &mut Context<'_, Self>) {
        if let Some(view) = &self.view {
            view.update(cx, |desk, cx| {
                desk.close_model_menu();
                cx.notify();
            });
        }
    }

    fn ensure_view(
        &mut self,
        theme: ResolvedTheme,
        ui: flowy_ui::UiContext,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let labels = self.cached_labels();
        if self.view.is_none() {
            let view =
                cx.new(|cx| StudioDesk::new(labels, theme, ui, window, cx));
            self.subscription =
                Some(cx.subscribe(&view, |this, desk, action, cx| {
                    this.on_action(desk, action, cx);
                }));
            self.view = Some(view);
            self.dirty = true;
            return;
        }
        if let Some(view) = &self.view
            && !view.read(cx).same_chrome(&labels, theme)
        {
            view.update(cx, |desk, _cx| {
                desk.set_labels(labels);
                desk.set_theme(theme);
                desk.set_ui(ui);
            });
        }
    }

    fn ensure_pump(&mut self, cx: &Context<'_, Self>) {
        if self.pump_started || self.catalog.as_os_str().is_empty() {
            return;
        }
        self.pump_started = true;
        cx.spawn(async move |this, cx| {
            loop {
                let catalog = this.update(cx, |desk, _| desk.catalog.clone());
                let Ok(catalog) = catalog else {
                    break;
                };
                let changed = cx
                    .background_executor()
                    .spawn(async move { pump_catalog(&catalog) })
                    .await;
                if changed
                    && this
                        .update(cx, |desk, cx| {
                            desk.dirty = true;
                            cx.notify();
                        })
                        .is_err()
                {
                    break;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
            }
        })
        .detach();
    }

    fn kick_pump(&self, cx: &Context<'_, Self>) {
        if self.catalog.as_os_str().is_empty() {
            return;
        }
        let catalog = self.catalog.clone();
        cx.spawn(async move |this, cx| {
            let changed = cx
                .background_executor()
                .spawn(async move { pump_catalog(&catalog) })
                .await;
            if changed {
                let _ = this.update(cx, |desk, cx| {
                    desk.dirty = true;
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn on_action(
        &mut self,
        desk: Entity<StudioDesk>,
        action: &StudioAction,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            StudioAction::OpenProject(id) => {
                self.opus_id = Some(id.clone());
                self.episode_id = None;
                self.place = StudioPlace::Project;
                self.refresh_account(cx);
            }
            StudioAction::Talk(id) => {
                cx.emit(CreationEvent::Continue(id.clone()));
            }
            StudioAction::DeleteProject(id) => {
                cx.emit(CreationEvent::DeleteProject(id.clone()));
            }
            StudioAction::Back => {
                if self.place == StudioPlace::Episode {
                    self.place = StudioPlace::Project;
                } else {
                    self.place = StudioPlace::Shelf;
                    self.opus_id = None;
                }
            }
            StudioAction::NewProject => {
                let title = desk.read(cx).title_text(cx);
                match create_project(
                    &self.catalog,
                    &title,
                    &self.aspect,
                    &self.style,
                ) {
                    Ok(id) => {
                        self.opus_id = Some(id);
                        self.place = StudioPlace::Project;
                        self.notice.clear();
                    }
                    Err(message) => self.notice = self.speak(&message),
                }
            }
            StudioAction::PickAspect(aspect) => {
                self.aspect.clone_from(aspect);
                self.smart_aspect = false;
                self.automatic = false;
                self.persist_aspect(aspect);
            }
            StudioAction::PickSmartAspect => {
                if !self.automatic {
                    self.smart_aspect = true;
                }
            }
            StudioAction::SetAutomatic(on) => self.automatic = *on,
            StudioAction::PickMediaKind(kind) => {
                if kind == "image" || kind == "video" {
                    self.media_kind.clone_from(kind);
                }
            }
            StudioAction::PickStyle(style) => {
                self.style.clone_from(style);
                self.persist_style(style);
            }
            StudioAction::OpenEpisode(id) => self.open_episode(id, cx),
            StudioAction::SelectStep(step) => self.step = *step,
            StudioAction::ShowLibrary(library) => self.library = *library,
            StudioAction::SaveScript => self.save(desk, cx),
            StudioAction::SaveRaw => self.save_raw_script(desk, cx),
            StudioAction::Rewrite => {
                self.persist_panes(&desk, cx);
                self.start_read(StudioJob::Rewrite, cx);
            }
            StudioAction::SkipRewrite => self.skip_script_rewrite(desk, cx),
            StudioAction::Extract => {
                self.persist_panes(&desk, cx);
                self.start_extract(String::new(), cx);
            }
            StudioAction::ExtractKind(kind) => {
                self.persist_panes(&desk, cx);
                self.start_extract(kind.clone(), cx);
            }
            StudioAction::BreakStoryboard => {
                self.persist_panes(&desk, cx);
                self.start_read(StudioJob::Board, cx);
            }
            StudioAction::GenerateImage(id) => {
                self.generate_image(id, "", cx);
            }
            StudioAction::GenerateStyling(payload) => {
                if let Some((bible, styling)) = payload.split_once('|') {
                    self.generate_image(bible, styling, cx);
                }
            }
            StudioAction::BatchImages => {
                self.generate_missing_images("", cx);
            }
            StudioAction::BatchImagesKind(kind) => {
                self.generate_missing_images(kind, cx);
            }
            StudioAction::UploadImage(id) => {
                let path = desk.read(cx).path_text(cx);
                self.upload(id, &path);
            }
            StudioAction::UploadStyling(payload) => {
                let path = desk.read(cx).path_text(cx);
                self.upload_styling(payload, &path);
            }
            StudioAction::UploadVoice(id) => {
                let path = desk.read(cx).path_text(cx);
                self.upload_character_voice(id, &path);
            }
            StudioAction::BrowseImage(id) => {
                self.browse_upload(BrowseKind::Image(id.clone()), cx);
            }
            StudioAction::BrowseStyling(payload) => {
                self.browse_upload(BrowseKind::Styling(payload.clone()), cx);
            }
            StudioAction::BrowseVoice(id) => {
                self.browse_upload(BrowseKind::Voice(id.clone()), cx);
            }
            StudioAction::RemoveVoice(id) => self.remove_voice(id),
            StudioAction::AddStyling(id) => {
                let name = desk.read(cx).styling_text(cx);
                let look = desk.read(cx).look_text(cx);
                self.add_character_styling(id, &name, &look);
            }
            StudioAction::SaveStyling(id) => {
                let look = desk.read(cx).look_text(cx);
                let styling = desk.read(cx).selected_styling_id();
                self.write_styling_look(id, styling.as_deref(), &look);
            }
            StudioAction::DeleteStyling(payload) => {
                if let Some((_, styling)) = payload.split_once('|') {
                    self.delete_character_styling(styling);
                }
            }
            StudioAction::PickShotStyling(payload) => {
                self.pick_shot_styling(payload);
            }
            StudioAction::AddAsset(kind) => {
                let name = desk.read(cx).name_text(cx);
                self.create_asset(kind, &name);
            }
            StudioAction::DeleteAsset(id) => self.remove_asset(id),
            StudioAction::SaveAssetNotes(id) => {
                let notes = desk.read(cx).note_text(cx);
                let look = desk.read(cx).look_text(cx);
                let styling = desk.read(cx).selected_styling_id();
                self.write_asset_notes(id, &notes, &look, styling.as_deref());
            }
            StudioAction::SavePicturePrompt(id) => {
                let prompt = desk.read(cx).picture_text(cx);
                self.write_picture_prompt(id, &prompt);
            }
            StudioAction::GenerateAssetPrompt(id) => {
                self.generate_asset_prompt(id, cx);
            }
            StudioAction::InsertMention(payload) => self.mention(payload),
            StudioAction::InsertVoice(payload) => self.voice_mention(payload),
            StudioAction::ToggleBind(payload) => self.toggle_shot_bind(payload),
            StudioAction::SyncMentions(id) => self.sync_shot_mentions(id),
            StudioAction::SaveShot(id) => self.persist_shot(desk, id, cx),
            StudioAction::GeneratePrompt(id) => {
                self.start_prompt(id, cx);
            }
            StudioAction::BatchPrompts => self.start_batch_prompts(&desk, cx),
            StudioAction::BatchBind => self.apply_batch_bind(&desk, cx),
            StudioAction::RetryFailed => self.retry_failed(cx),
            StudioAction::SaveSnapshot(kind) => self.store_snapshot(kind),
            StudioAction::RestoreSnapshot(id) => {
                self.restore_episode_snapshot(id);
            }
            StudioAction::ExportSidecar(kind) => {
                self.export_sidecar(desk, kind, cx);
            }
            StudioAction::MarkComplete => self.mark_complete(),
            StudioAction::GenerateVideo(id) => {
                self.generate_video(id, cx);
            }
            StudioAction::RetryShot(id) => self.retry_shot(id, cx),
            StudioAction::BatchVideo => self.batch(cx),
            StudioAction::AdoptTake(id) => self.adopt(id),
            StudioAction::DeleteTake(id) => self.remove_take(id),
            StudioAction::DeleteFilm(id) => self.remove_film(id),
            StudioAction::Recover(id) => self.recover(id, cx),
            StudioAction::ForceNew(id) => self.force_new(id, cx),
            StudioAction::Cancel(id) => self.cancel_task(id),
            StudioAction::Play(rel) => {
                self.play(rel, desk, cx);
                return;
            }
            StudioAction::ModelMenuChanged => return,
            StudioAction::Export => self.export_film(desk, cx),
            StudioAction::ToggleBurn => self.burn = !self.burn,
            StudioAction::SetStatus(status) => self.status(status),
            StudioAction::RefreshAccount => self.refresh_account(cx),
            StudioAction::PickImageModel(model) => {
                if !self.automatic {
                    self.image_model.clone_from(model);
                }
            }
            StudioAction::PickImageSize(size) => {
                self.image_size =
                    flowy_media_gateway::image_size_token(size).to_string();
            }
            StudioAction::PickVideoModel(model) => {
                if !self.automatic {
                    self.video_model.clone_from(model);
                    self.video_resolution = flowy_media_gateway::fit_resolution(
                        &self.video_model,
                        &self.video_resolution,
                    );
                }
            }
            StudioAction::PickVideoResolution(resolution) => {
                if !self.automatic {
                    self.video_resolution = flowy_media_gateway::fit_resolution(
                        &self.video_model,
                        resolution,
                    );
                }
            }
            StudioAction::PickTextModel(model) => {
                if !self.automatic {
                    self.pick_text_tier(model, cx);
                }
            }
        }
        self.dirty = true;
        cx.notify();
    }

    fn open_episode(&mut self, episode_id: &str, cx: &Context<'_, Self>) {
        let Some(open) = self
            .opus_id
            .as_deref()
            .and_then(|id| find_opus(&self.catalog, id))
        else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        match ensure_episode(
            &store,
            std::path::Path::new(&open.folder),
            Some(episode_id).filter(|id| !id.is_empty()),
        ) {
            Ok((id, _)) => {
                self.episode_id = Some(id);
                self.place = StudioPlace::Episode;
                self.script_generation =
                    self.script_generation.saturating_add(1);
                self.notice.clear();
                self.kick_pump(cx);
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn persist_panes(&self, desk: &Entity<StudioDesk>, cx: &Context<'_, Self>) {
        if let Some(raw) = desk.read(cx).raw_request(cx)
            && let Some(open) = self.current_script()
        {
            let _ = self.write_raw(&open, &raw.text);
        }
        if let Some(request) = desk.read(cx).script_request(cx)
            && let Some(open) = self.current_script()
        {
            let _ = save_script(
                std::path::Path::new(&open.folder),
                &open.script_rel,
                &request.text,
                &request.base_hash,
            );
        }
    }

    fn save(&mut self, desk: Entity<StudioDesk>, cx: &mut Context<'_, Self>) {
        let Some(request) = desk.read(cx).script_request(cx) else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        match save_script(
            std::path::Path::new(&open.folder),
            &open.script_rel,
            &request.text,
            &request.base_hash,
        ) {
            Ok(()) => {
                if let Some(raw) = desk.read(cx).raw_request(cx) {
                    let _ = self.write_raw(&open, &raw.text);
                }
                desk.update(cx, StudioDesk::confirm_script);
                self.notice.clear();
                self.step = StudioStep::Assets;
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn save_raw_script(
        &mut self,
        desk: Entity<StudioDesk>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(request) = desk.read(cx).raw_request(cx) else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        match self.write_raw(&open, &request.text) {
            Ok(()) => {
                desk.update(cx, StudioDesk::confirm_script);
                self.notice.clear();
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn write_raw(&self, open: &ScriptRef, text: &str) -> Result<(), String> {
        let store = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        )
        .map_err(|_| "store".to_string())?;
        save_raw(
            &store,
            std::path::Path::new(&open.folder),
            &open.episode_id,
            &open.script_rel,
            open.source_rel.as_deref(),
            text,
        )
        .map(|_| ())
    }

    fn skip_script_rewrite(
        &mut self,
        desk: Entity<StudioDesk>,
        cx: &Context<'_, Self>,
    ) {
        let Some(raw) = desk.read(cx).raw_request(cx) else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice = self.labels().fault_store.to_string();
            return;
        };
        if let Err(message) = self.write_raw(&open, &raw.text) {
            self.notice = self.speak(&message);
            return;
        }
        match skip_rewrite(
            &store,
            std::path::Path::new(&open.folder),
            &open.episode_id,
            &open.script_rel,
            &raw.text,
        ) {
            Ok(()) => {
                self.script_generation =
                    self.script_generation.saturating_add(1);
                self.step = StudioStep::Assets;
                self.notice.clear();
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn start_read(&mut self, kind: StudioJob, cx: &mut Context<'_, Self>) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        self.busy = true;
        self.notice = match kind {
            StudioJob::Extract => self.phrase(
                "studio.extracting",
                "正在用文本模型提取角色、场景和道具。",
            ),
            StudioJob::Board | StudioJob::Prompt | StudioJob::Prompts => {
                self.phrase("studio.splitting", "正在用文本模型拆分镜。")
            }
            StudioJob::Rewrite => {
                self.phrase("studio.rewriting", "正在用文本模型改写剧本。")
            }
            StudioJob::Picture | StudioJob::AssetPrompt => self
                .phrase("studio.picturing", "正在用文本模型写参考图提示词。"),
            StudioJob::Pictures => self.phrase(
                "studio.filling_assets",
                "正在补齐还没有参考图的人物和场景。",
            ),
        };
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id.clone(),
            episode_id: open.episode_id.clone(),
            script_rel: open.script_rel,
            source_rel: open.source_rel.unwrap_or_default(),
            kind,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
            styling_id: String::new(),
            extract_kind: String::new(),
            picture_kind: String::new(),
            segment_id: String::new(),
            image_model: String::new(),
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn start_extract(&mut self, kind: String, cx: &mut Context<'_, Self>) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        self.busy = true;
        self.notice = self.phrase(
            "studio.extracting",
            "正在用文本模型提取角色、场景和道具。",
        );
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id.clone(),
            episode_id: open.episode_id.clone(),
            script_rel: open.script_rel,
            source_rel: open.source_rel.unwrap_or_default(),
            kind: StudioJob::Extract,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
            styling_id: String::new(),
            extract_kind: kind,
            picture_kind: String::new(),
            segment_id: String::new(),
            image_model: String::new(),
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn generate_asset_prompt(
        &mut self,
        bible_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_opus() else {
            return;
        };
        self.busy = true;
        self.notice =
            self.phrase("studio.picturing", "正在用文本模型写参考图提示词。");
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id,
            episode_id: self.episode_id.clone().unwrap_or_default(),
            script_rel: String::new(),
            source_rel: String::new(),
            kind: StudioJob::AssetPrompt,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: bible_id.to_string(),
            styling_id: String::new(),
            extract_kind: String::new(),
            picture_kind: String::new(),
            segment_id: String::new(),
            image_model: String::new(),
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn start_batch_prompts(
        &mut self,
        desk: &Entity<StudioDesk>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_script() else {
            return;
        };
        self.busy = true;
        self.notice = self.phrase("studio.splitting", "正在用文本模型拆分镜。");
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id,
            episode_id: open.episode_id,
            script_rel: open.script_rel,
            source_rel: open.source_rel.unwrap_or_default(),
            kind: StudioJob::Prompts,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
            styling_id: String::new(),
            extract_kind: String::new(),
            picture_kind: String::new(),
            segment_id: desk.read(cx).batch_ids().join(","),
            image_model: String::new(),
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn apply_batch_bind(
        &mut self,
        desk: &Entity<StudioDesk>,
        cx: &Context<'_, Self>,
    ) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let selected = desk.read(cx).batch_ids();
        let (scene, ops) = desk.read(cx).batch_bind_plan();
        self.notice =
            match batch_bind(&store, &open.episode_id, &selected, &scene, &ops)
            {
                Ok(count) => {
                    Self::counted(count, self.labels().batch_bind.as_ref())
                }
                Err(message) => self.speak(&message),
            };
    }

    fn start_prompt(&mut self, segment_id: &str, cx: &mut Context<'_, Self>) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_script() else {
            return;
        };
        self.busy = true;
        self.notice = self.phrase("studio.splitting", "正在用文本模型拆分镜。");
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id.clone(),
            episode_id: open.episode_id.clone(),
            script_rel: open.script_rel,
            source_rel: open.source_rel.unwrap_or_default(),
            kind: StudioJob::Prompt,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
            styling_id: String::new(),
            extract_kind: String::new(),
            picture_kind: String::new(),
            segment_id: segment_id.to_string(),
            image_model: String::new(),
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn spawn_read(
        &mut self,
        request: StudioRequest,
        cx: &mut Context<'_, Self>,
    ) {
        self.read_task = spawn_one_shot(
            self,
            cx,
            "studio-read",
            move || run_read(request),
            |_| Err("store".to_string()),
            |desk, result, cx| {
                desk.busy = false;
                desk.notice = match result {
                    Ok(done) => {
                        if done.reload {
                            desk.script_generation =
                                desk.script_generation.saturating_add(1);
                        }
                        let labels = desk.labels();
                        match done.kind {
                            StudioJob::Rewrite => {
                                labels.rewrite_saved.to_string()
                            }
                            StudioJob::Extract => Self::counted(
                                done.count,
                                labels.extract.as_ref(),
                            ),
                            StudioJob::Board => {
                                Self::counted(done.count, labels.split.as_ref())
                            }
                            StudioJob::Picture => Self::counted(
                                done.count,
                                labels.generate_image.as_ref(),
                            ),
                            StudioJob::Pictures => Self::counted(
                                done.count,
                                labels.fill_assets.as_ref(),
                            ),
                            StudioJob::Prompt | StudioJob::Prompts => {
                                labels.regen_prompt.to_string()
                            }
                            StudioJob::AssetPrompt => {
                                labels.picture_regen.to_string()
                            }
                        }
                    }
                    Err(message) => desk.speak(&message),
                };
                desk.dirty = true;
                desk.kick_pump(cx);
                cx.notify();
            },
        );
    }

    fn chosen_aspect(&self, stored: Option<String>) -> String {
        if self.smart_aspect {
            "adaptive".to_string()
        } else {
            stored.unwrap_or_else(|| self.aspect.clone())
        }
    }

    fn persist_aspect(&mut self, aspect: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice =
                self.phrase("studio.prefs_unsaved", "画幅没有写入作品。");
            return;
        };
        let saved = match store.project() {
            Ok(Some(_)) => store.set_aspect(aspect).is_ok(),
            Ok(None) => store
                .save_project(&flowy_production::ProjectRow {
                    opus_id: open.opus_id,
                    title: open.title,
                    aspect_ratio: aspect.to_string(),
                    style_id: self.style.clone(),
                    status: "draft".to_string(),
                })
                .is_ok(),
            Err(_) => false,
        };
        if !saved {
            self.notice =
                self.phrase("studio.prefs_unsaved", "画幅没有写入作品。");
        }
    }

    fn persist_style(&mut self, style: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice =
                self.phrase("studio.prefs_unsaved", "画幅没有写入作品。");
            return;
        };
        let Ok(Some(mut project)) = store.project() else {
            return;
        };
        project.style_id = style.to_string();
        if store.save_project(&project).is_err() {
            self.notice =
                self.phrase("studio.prefs_unsaved", "画幅没有写入作品。");
        }
    }

    fn phrase(&self, key: &str, fallback: &str) -> String {
        self.i18n
            .as_ref()
            .map(|i18n| i18n.t(key))
            .filter(|value| value != key)
            .unwrap_or_else(|| fallback.to_string())
    }

    fn speak(&self, message: &str) -> String {
        let labels = self.labels();
        let trimmed = message.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let lower = trimmed.to_ascii_lowercase();
        if lower.contains("insufficient_credits")
            || trimmed.contains("积分不足")
            || trimmed == "credits"
        {
            return labels.credits_low.to_string();
        }
        if lower.contains("sensitive") {
            return labels.fault_sensitive.to_string();
        }
        match trimmed {
            "store" => labels.fault_store.to_string(),
            "json" => labels.fault_json.to_string(),
            "script" => labels.no_script.to_string(),
            "model" => {
                self.phrase("studio.no_text_model", "没有可用的文本模型。")
            }
            "upload" => labels.fault_upload.to_string(),
            "export" => labels.fault_export.to_string(),
            "need_ref" => labels.need_ref.to_string(),
            "voice" => labels.voice_hint.to_string(),
            "unknown"
            | "unknown_submit"
            | "submission_unknown"
            | "the submit response was not stored" => {
                labels.unknown_submit.to_string()
            }
            "auth" => labels.fault_auth.to_string(),
            "cancelled" => labels.fault_cancelled.to_string(),
            "download failed" | "download retrying" => {
                labels.fault_download.to_string()
            }
            other => other.to_string(),
        }
    }

    fn pick_text_tier(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let Some((locked, unavailable)) = self
            .text_rows
            .iter()
            .find(|row| tier_key(row.tier) == id)
            .map(|row| (row.locked, row.unavailable))
        else {
            return;
        };
        if unavailable {
            self.notice = self.phrase("model.unavailable", "暂不可用");
            return;
        }
        if locked {
            self.notice =
                self.phrase("notice.upgrade_later", "升级后可以使用这一档。");
            return;
        }
        let Some(tier) = parse_tier(id) else {
            return;
        };
        cx.emit(CreationEvent::SelectTier(tier));
    }

    fn apply_media_access(&mut self) {
        let tier = self.media_tier.max(i32::from(self.session_tier));
        pump::apply_access(&mut self.image_choices, tier);
        pump::apply_access(&mut self.video_choices, tier);
    }

    fn media_cards(
        &self,
        models: &[pump::CatalogModel],
    ) -> Vec<flowy_create::ModelChoice> {
        models
            .iter()
            .map(|model| flowy_create::ModelChoice {
                badge: if model.locked {
                    if model.min_tier >= 2 {
                        self.phrase("credits.plan_ultra", "Ultra").into()
                    } else {
                        self.phrase("credits.plan_pro", "Pro").into()
                    }
                } else {
                    gpui::SharedString::default()
                },
                id: model.id.clone().into(),
                name: model.name.clone().into(),
                detail: if model.locked {
                    self.phrase("notice.upgrade_later", "升级尚未开通").into()
                } else {
                    gpui::SharedString::default()
                },
                locked: model.locked,
            })
            .collect()
    }

    fn text_cards(&self) -> Vec<flowy_create::ModelChoice> {
        self.text_rows
            .iter()
            .map(|row| {
                let (key, fallback) = match row.tier {
                    flowy_agent::Model::Max => ("model.max", "2.0 Max"),
                    flowy_agent::Model::Standard => ("model.standard", "2.0"),
                    _ => ("model.lite", "2.0 Lite"),
                };
                let locked = row.locked || row.unavailable;
                let detail = if locked {
                    self.phrase("model.unavailable", "暂不可用")
                } else {
                    self.phrase(row.tier.detail_key(), "")
                };
                flowy_create::ModelChoice {
                    id: tier_key(row.tier).into(),
                    name: self.phrase(key, fallback).into(),
                    detail: detail.into(),
                    locked,
                    badge: if row.pro {
                        self.phrase("model.pro", "Pro").into()
                    } else {
                        gpui::SharedString::default()
                    },
                }
            })
            .collect()
    }

    fn generate_missing_images(
        &mut self,
        kind: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_opus() else {
            return;
        };
        self.busy = true;
        self.notice = self.phrase(
            "studio.filling_assets",
            "正在补齐还没有参考图的人物和场景。",
        );
        let image_model = if self.image_model.is_empty() {
            "image".to_string()
        } else {
            self.image_model.clone()
        };
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id,
            episode_id: self.episode_id.clone().unwrap_or_default(),
            script_rel: String::new(),
            source_rel: String::new(),
            kind: StudioJob::Pictures,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
            styling_id: String::new(),
            extract_kind: String::new(),
            picture_kind: kind.to_string(),
            segment_id: String::new(),
            image_model,
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn generate_image(
        &mut self,
        bible_id: &str,
        styling_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        if self.busy {
            return;
        }
        let Some(open) = self.current_opus() else {
            return;
        };
        self.busy = true;
        self.notice =
            self.phrase("studio.picturing", "正在用文本模型写参考图提示词。");
        let image_model = if self.image_model.is_empty() {
            "image".to_string()
        } else {
            self.image_model.clone()
        };
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id,
            episode_id: self.episode_id.clone().unwrap_or_default(),
            script_rel: String::new(),
            source_rel: String::new(),
            kind: StudioJob::Picture,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: bible_id.to_string(),
            styling_id: styling_id.to_string(),
            extract_kind: String::new(),
            picture_kind: String::new(),
            segment_id: String::new(),
            image_model,
            image_size: self.image_size.clone(),
            style_id: self.style.clone(),
        };
        self.spawn_read(request, cx);
    }

    fn upload(&mut self, bible_id: &str, path: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice =
            upload_image(&store, bible_id, std::path::Path::new(path.trim()))
                .err()
                .map_or_default(|message| self.speak(&message));
    }

    fn upload_styling(&mut self, payload: &str, path: &str) {
        let Some((_, styling_id)) = payload.split_once('|') else {
            return;
        };
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let source = std::path::Path::new(path.trim());
        self.notice = match flowy_core::fs::read(source) {
            Ok(bytes) => {
                let extension = source
                    .extension()
                    .and_then(|text| text.to_str())
                    .unwrap_or("png");
                store
                    .record_styling_bytes(styling_id, &bytes, extension)
                    .map(|_| ())
                    .map_err(|_| "store".to_string())
                    .err()
                    .map_or_default(|message| self.speak(&message))
            }
            Err(_) => self.speak("upload"),
        };
    }

    fn upload_character_voice(&mut self, bible_id: &str, path: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice =
            upload_voice(&store, bible_id, std::path::Path::new(path.trim()))
                .err()
                .map_or_default(|message| self.speak(&message));
    }

    fn browse_upload(&self, kind: BrowseKind, cx: &Context<'_, Self>) {
        let prompt = self.labels().pick_file.to_string();
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(prompt.into()),
        });
        cx.spawn(async move |this, cx| {
            let result = picked.await;
            let path = match result {
                Ok(Ok(Some(paths))) => paths
                    .into_iter()
                    .next()
                    .map(|path| path.to_string_lossy().into_owned()),
                _ => None,
            };
            let Some(path) = path else {
                return;
            };
            let _ = this.update(cx, |desk, cx| {
                match kind {
                    BrowseKind::Image(id) => desk.upload(&id, &path),
                    BrowseKind::Styling(payload) => {
                        desk.upload_styling(&payload, &path);
                    }
                    BrowseKind::Voice(id) => {
                        desk.upload_character_voice(&id, &path);
                    }
                }
                desk.dirty = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn remove_voice(&self, bible_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.clear_voice(bible_id);
    }

    fn add_character_styling(
        &mut self,
        bible_id: &str,
        name: &str,
        notes: &str,
    ) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice = add_styling(&store, bible_id, name, notes)
            .err()
            .map_or_default(|message| self.speak(&message));
    }

    fn delete_character_styling(&self, styling_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.delete_styling(styling_id);
    }

    fn pick_shot_styling(&self, payload: &str) {
        let mut parts = payload.splitn(3, '|');
        let (Some(segment_id), Some(bible_id), Some(styling_id)) =
            (parts.next(), parts.next(), parts.next())
        else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let pick = if styling_id.is_empty() {
            None
        } else {
            Some(styling_id)
        };
        let _ = store.set_shot_styling(segment_id, bible_id, pick);
    }

    fn create_asset(&mut self, kind: &str, name: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice = add_asset(&store, kind, name)
            .err()
            .map_or_default(|message| self.speak(&message));
    }

    fn remove_asset(&self, bible_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.delete_bible(bible_id);
    }

    fn write_asset_notes(
        &mut self,
        bible_id: &str,
        notes: &str,
        look: &str,
        styling_id: Option<&str>,
    ) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let look = if styling_id.is_some() {
            store
                .assets()
                .ok()
                .and_then(|assets| {
                    assets.into_iter().find(|asset| asset.bible_id == bible_id)
                })
                .and_then(|asset| {
                    store.read_rel(&asset.file_rel).ok().map(|bytes| {
                        flowy_production::bible_field(
                            &String::from_utf8_lossy(&bytes),
                            "妆造",
                        )
                    })
                })
                .unwrap_or_default()
        } else {
            look.to_string()
        };
        self.notice = save_asset_notes(&store, bible_id, notes, &look)
            .err()
            .map_or_default(|message| self.speak(&message));
    }

    fn write_picture_prompt(&mut self, bible_id: &str, prompt: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice = save_picture_prompt(&store, bible_id, prompt)
            .err()
            .map_or_default(|message| self.speak(&message));
    }

    fn write_styling_look(
        &mut self,
        bible_id: &str,
        styling_id: Option<&str>,
        look: &str,
    ) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice = if let Some(styling_id) = styling_id {
            save_styling_look(&store, bible_id, styling_id, look)
        } else {
            let notes = store
                .assets()
                .ok()
                .and_then(|assets| {
                    assets.into_iter().find(|asset| asset.bible_id == bible_id)
                })
                .and_then(|asset| {
                    store.read_rel(&asset.file_rel).ok().map(|bytes| {
                        let markdown = String::from_utf8_lossy(&bytes);
                        let appearance =
                            flowy_production::bible_field(&markdown, "样貌");
                        if appearance.is_empty() {
                            flowy_production::visual_notes(&markdown)
                        } else {
                            appearance
                        }
                    })
                })
                .unwrap_or_default();
            save_asset_notes(&store, bible_id, &notes, look)
        }
        .err()
        .map_or_default(|message| self.speak(&message));
    }

    fn voice_mention(&self, payload: &str) {
        let Some((segment_id, name)) = payload.split_once('|') else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = insert_voice(&store, segment_id, name);
    }

    fn persist_shot(
        &mut self,
        desk: Entity<StudioDesk>,
        segment_id: &str,
        cx: &Context<'_, Self>,
    ) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let Ok(segment) = store.segment(segment_id) else {
            return;
        };
        let prompt = desk.read(cx).prompt_text(cx);
        let duration = desk.read(cx).duration_text(cx);
        let story = desk.read(cx).story_text(cx);
        let mood = desk.read(cx).mood_text(cx);
        let description = if story.trim().is_empty() {
            segment.description.as_str()
        } else {
            story.as_str()
        };
        let atmosphere = if mood.trim().is_empty() {
            segment.atmosphere.as_str()
        } else {
            mood.as_str()
        };
        self.notice = save_shot(
            &store,
            segment_id,
            description,
            atmosphere,
            &prompt,
            &duration,
        )
        .err()
        .map_or_default(|message| self.speak(&message));
    }

    fn retry_failed(&mut self, cx: &Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        if self.video_model.trim().is_empty() {
            self.notice =
                self.phrase("studio.no_video_model", "先选一个视频模型。");
            return;
        }
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        self.notice = match retry_failed_videos(
            &store,
            &open.episode_id,
            &self.video_model,
            &aspect,
            &self.video_resolution,
        ) {
            Ok(count) => {
                self.kick_pump(cx);
                Self::counted(count, &self.labels().batch_done)
            }
            Err(message) => self.speak(&message),
        };
    }

    fn store_snapshot(&mut self, kind: &str) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let payload = if kind == "storyboards" {
            board_payload(&store, &open.episode_id)
        } else {
            read_script(std::path::Path::new(&open.folder), &open.script_rel)
        };
        self.notice = keep_snapshot(&store, &open.episode_id, kind, &payload)
            .err()
            .map_or_default(|message| self.speak(&message));
    }

    fn restore_episode_snapshot(&mut self, snapshot_id: &str) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        match restore_snapshot(
            &store,
            std::path::Path::new(&open.folder),
            &open.episode_id,
            &open.script_rel,
            snapshot_id,
        ) {
            Ok(reload) => {
                if reload {
                    self.script_generation =
                        self.script_generation.saturating_add(1);
                }
                self.notice.clear();
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn export_sidecar(
        &mut self,
        desk: Entity<StudioDesk>,
        kind: &str,
        cx: &Context<'_, Self>,
    ) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let selected = desk.read(cx).export_ids();
        match write_sidecars(&store, &open.episode_id, &selected, kind) {
            Ok(rel) => {
                self.open_external(&rel);
                self.notice.clear();
            }
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn mark_complete(&mut self) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let done = store
            .project()
            .ok()
            .flatten()
            .is_some_and(|project| project.status == "completed");
        let next = if done { "active" } else { "completed" };
        let _ = store.set_episode_status(&open.episode_id, next);
        let _ = set_status(&store, next);
        self.notice = if done {
            self.labels().status_active.to_string()
        } else {
            self.labels().status_completed.to_string()
        };
    }

    fn remove_take(&self, take_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.delete_take(take_id);
    }

    fn remove_film(&self, film_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.delete_film(film_id);
    }

    fn mention(&self, payload: &str) {
        let Some((segment_id, name)) = payload.split_once('|') else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = insert_mention(&store, segment_id, name);
    }

    fn toggle_shot_bind(&self, payload: &str) {
        let Some((segment_id, bible_id)) = payload.split_once('|') else {
            return;
        };
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = toggle_bind(&store, segment_id, bible_id);
    }

    fn sync_shot_mentions(&self, segment_id: &str) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = sync_mentions(&store, segment_id);
    }

    fn retry_shot(&mut self, id: &str, cx: &Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice = self.labels().fault_store.to_string();
            return;
        };
        if self.video_model.trim().is_empty() {
            self.notice =
                self.phrase("studio.no_video_model", "先选一个视频模型。");
            return;
        }
        let model = self.video_model.as_str();
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        self.notice = match retry_shot_video(
            &store,
            &open.episode_id,
            id,
            model,
            &aspect,
            &self.video_resolution,
        ) {
            Ok(()) => {
                self.kick_pump(cx);
                self.phrase("studio.queued_shot", "这一镜已排队。")
            }
            Err(message) => self.speak(&message),
        };
    }

    fn generate_video(&mut self, id: &str, cx: &Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice = self.labels().fault_store.to_string();
            return;
        };
        if self.video_model.trim().is_empty() {
            self.notice =
                self.phrase("studio.no_video_model", "先选一个视频模型。");
            return;
        }
        let model = self.video_model.as_str();
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        self.notice = match enqueue_video(
            &store,
            &open.episode_id,
            id,
            model,
            &aspect,
            &self.video_resolution,
            false,
        ) {
            Ok(()) => {
                self.kick_pump(cx);
                self.phrase("studio.queued_shot", "这一镜已排队。")
            }
            Err(message) => self.speak(&message),
        };
    }

    fn batch(&mut self, cx: &Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice = self.labels().fault_store.to_string();
            return;
        };
        if self.video_model.trim().is_empty() {
            self.notice =
                self.phrase("studio.no_video_model", "先选一个视频模型。");
            return;
        }
        let model = self.video_model.as_str();
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        let queued = self.labels().batch_done.to_string();
        let selected = self
            .view
            .as_ref()
            .map_or_default(|desk| desk.read(cx).batch_ids());
        self.notice = match enqueue_batch(
            &store,
            &open.episode_id,
            model,
            &aspect,
            &self.video_resolution,
            &selected,
        ) {
            Ok(count) => {
                self.kick_pump(cx);
                Self::counted(count, &queued)
            }
            Err(message) => self.speak(&message),
        };
    }

    fn adopt(&self, take_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = store.adopt_take(take_id);
    }

    fn recover(&mut self, task_id: &str, cx: &Context<'_, Self>) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        self.notice = recover_task(&store, task_id)
            .err()
            .map_or_default(|message| self.speak(&message));
        if self.notice.is_empty() {
            self.kick_pump(cx);
        }
    }

    fn cancel_task(&self, task_id: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        cancel(
            &self.catalog,
            std::path::Path::new(&open.folder),
            &open.opus_id,
            task_id,
        );
    }

    fn force_new(&mut self, task_id: &str, cx: &Context<'_, Self>) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            self.notice = self.labels().fault_store.to_string();
            return;
        };
        let video = store.task(task_id).is_ok_and(|task| task.kind == "video");
        if video && self.video_model.trim().is_empty() {
            self.notice =
                self.phrase("studio.no_video_model", "先选一个视频模型。");
            return;
        }
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        self.notice = match force_task(
            &store,
            task_id,
            self.video_model.as_str(),
            &aspect,
            &self.video_resolution,
        ) {
            Ok(()) => {
                self.kick_pump(cx);
                if video {
                    self.phrase("studio.queued_shot", "这一镜已排队。")
                } else {
                    self.labels().batch_done.to_string()
                }
            }
            Err(message) => self.speak(&message),
        };
    }

    fn play(
        &self,
        rel: &str,
        desk: Entity<StudioDesk>,
        cx: &mut Context<'_, Self>,
    ) {
        if is_video_rel(rel) {
            self.play_video(rel, desk, cx);
            return;
        }
        self.open_external(rel);
    }

    fn open_external(&self, rel: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        if let Some(path) = playable(std::path::Path::new(&open.folder), rel) {
            let _ = open::that(path);
        }
    }

    fn play_video(
        &self,
        rel: &str,
        desk: Entity<StudioDesk>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Some(path) = playable(std::path::Path::new(&open.folder), rel)
        else {
            desk.update(cx, |view, cx| {
                view.open_player(rel.to_string(), cx);
                view.fail_player(rel, cx);
            });
            return;
        };
        let rel = rel.to_string();
        desk.update(cx, |view, cx| {
            view.open_player(rel.clone(), cx);
        });
        let ffmpeg = pump::ffmpeg_binary(&self.catalog);
        if ffmpeg.is_none() {
            desk.update(cx, |view, cx| {
                view.fail_player(&rel, cx);
            });
            return;
        }
        cx.spawn(async move |this, cx| {
            let clips = cx
                .background_executor()
                .spawn({
                    let path = path.clone();
                    async move {
                        let Some(binary) = ffmpeg else {
                            return Vec::new();
                        };
                        flowy_media_jobs::preview_frames(&binary, &path)
                            .unwrap_or_default()
                    }
                })
                .await;
            let played = !clips.is_empty();
            desk.update(cx, |view, cx| {
                if clips.is_empty() {
                    view.fail_player(&rel, cx);
                } else {
                    view.set_player_clips(&rel, clips, cx);
                }
            });
            if played {
                let _ = this.update(cx, |desk, cx| {
                    desk.kick_pump(cx);
                });
            }
        })
        .detach();
    }

    fn export_film(
        &mut self,
        desk: Entity<StudioDesk>,
        cx: &Context<'_, Self>,
    ) {
        let Some(open) = self.current_script() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        if missing_ffmpeg(&self.catalog) {
            self.notice = self.labels().missing_ffmpeg.to_string();
        }
        let selected = desk.read(cx).export_ids();
        match queue_film(&store, &open.episode_id, self.burn, &selected) {
            Ok(()) => self.kick_pump(cx),
            Err(message) => self.notice = self.speak(&message),
        }
    }

    fn status(&self, status: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let _ = set_status(&store, status);
    }

    fn refresh_account(&self, cx: &Context<'_, Self>) {
        let catalog = self.catalog.clone();
        cx.spawn(async move |this, cx| {
            let account = cx
                .background_executor()
                .spawn(async move { account_snapshot(&catalog) })
                .await;
            let _ = this.update(cx, |desk, cx| {
                desk.signed_in = account.signed_in;
                desk.balance = account.balance;
                if account.image_ready || account.video_ready {
                    desk.media_tier = account.media_tier;
                }
                if !account.signed_in || account.image_ready {
                    desk.image_choices.clone_from(&account.image);
                }
                if !account.signed_in || account.video_ready {
                    desk.video_choices.clone_from(&account.video);
                }
                desk.apply_media_access();
                desk.image_model = pump::resolve_model(
                    &desk.image_model,
                    &desk.image_choices,
                    false,
                );
                desk.video_model = pump::resolve_model(
                    &desk.video_model,
                    &desk.video_choices,
                    true,
                );
                desk.dirty = true;
                cx.notify();
            });
        })
        .detach();
    }

    fn snapshot(&self, entries: &[OpusLibraryEntry]) -> StudioSnapshot {
        let mut snapshot = StudioSnapshot {
            place: self.place,
            step: self.step,
            library: self.library,
            burn: self.burn,
            opus_id: self.opus_id.clone().unwrap_or_default().into(),
            title: self
                .opus_id
                .as_deref()
                .and_then(|id| find_opus(&self.catalog, id))
                .map_or_else(String::new, |open| open.title)
                .into(),
            episode_title: gpui::SharedString::default(),
            busy: self.busy,
            aspect: self.aspect.clone().into(),
            automatic: self.automatic,
            smart_aspect: self.smart_aspect,
            media_kind: self.media_kind.clone().into(),
            image_size: flowy_media_gateway::image_size_token(&self.image_size)
                .into(),
            video_resolution: flowy_media_gateway::fit_resolution(
                &self.video_model,
                &self.video_resolution,
            )
            .into(),
            video_resolutions: flowy_media_gateway::resolution_choices(
                &self.video_model,
            )
            .iter()
            .map(|choice| (*choice).into())
            .collect(),
            style: self.style.clone().into(),
            status: "draft".into(),
            notice: self.notice.clone().into(),
            script: String::new(),
            raw_script: String::new(),
            script_generation: self.script_generation,
            script_snapshots: Vec::new(),
            board_snapshots: Vec::new(),
            projects: project_cards(entries, &self.catalog),
            episodes: Vec::new(),
            assets: Vec::new(),
            segments: Vec::new(),
            films: Vec::new(),
            tasks: Vec::new(),
            account: flowy_create::AccountStrip {
                balance: self.balance,
                image_model: self.image_model.clone().into(),
                video_model: self.video_model.clone().into(),
                text_model: self.text_tier.clone().into(),
                image_choices: self.media_cards(&self.image_choices),
                video_choices: self.media_cards(&self.video_choices),
                text_choices: self.text_cards(),
                signed_in: self.signed_in,
            },
            opus_root: String::new(),
            ref_limit: flowy_media_gateway::video_caps(&self.video_model)
                .max_images,
        };
        if let Some(open) = self.current_opus() {
            snapshot.opus_root.clone_from(&open.folder);
            if let Ok(store) = open_store(
                &self.catalog,
                &open.opus_id,
                std::path::Path::new(&open.folder),
            ) {
                if let Some(project) = store.project().ok().flatten() {
                    snapshot.aspect = project.aspect_ratio.into();
                    snapshot.style = project.style_id.into();
                    snapshot.status = project.status.into();
                }
                snapshot.episodes = episode_cards(&store);
                snapshot.assets = asset_cards(&store);
                snapshot.tasks = task_cards(&store);
                if let Some(episode_id) = &self.episode_id {
                    snapshot.films = film_cards(&store, episode_id);
                    if let Some(episode) =
                        store.episodes().ok().and_then(|rows| {
                            rows.into_iter()
                                .find(|episode| episode.id == *episode_id)
                        })
                    {
                        snapshot.episode_title = episode.title.into();
                    }
                }
                if let Some(script) = self.current_script() {
                    snapshot.script = read_script(
                        std::path::Path::new(&open.folder),
                        &script.script_rel,
                    );
                    snapshot.raw_script = script
                        .source_rel
                        .as_deref()
                        .filter(|rel| !rel.is_empty())
                        .map_or_else(
                            || snapshot.script.clone(),
                            |rel| {
                                read_script(
                                    std::path::Path::new(&open.folder),
                                    rel,
                                )
                            },
                        );
                    snapshot.segments =
                        segment_cards(&store, &script.episode_id);
                    snapshot.script_snapshots =
                        snapshot_cards(&store, &script.episode_id, "script");
                    snapshot.board_snapshots = snapshot_cards(
                        &store,
                        &script.episode_id,
                        "storyboards",
                    );
                }
            }
        }
        snapshot
    }

    fn current_opus(&self) -> Option<apply::OpenOpus> {
        self.opus_id
            .as_deref()
            .and_then(|id| find_opus(&self.catalog, id))
    }

    fn current_script(&self) -> Option<ScriptRef> {
        let open = self.current_opus()?;
        let episode_id = self.episode_id.clone()?;
        let store = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        )
        .ok()?;
        let episode = store
            .episodes()
            .ok()?
            .into_iter()
            .find(|episode| episode.id == episode_id)?;
        Some(ScriptRef {
            opus_id: open.opus_id,
            folder: open.folder,
            episode_id,
            script_rel: episode.script_rel,
            source_rel: episode.source_rel,
        })
    }

    fn counted(count: usize, label: &str) -> String {
        format!("{count} · {label}")
    }

    fn cached_labels(&mut self) -> StudioLabels {
        if let Some(labels) = &self.labels {
            return labels.clone();
        }
        let labels = self.labels();
        self.labels = Some(labels.clone());
        labels
    }

    fn labels(&self) -> StudioLabels {
        let text = |key: &str, fallback: &str| {
            self.i18n
                .as_ref()
                .map(|i18n| i18n.t(key))
                .filter(|value| value != key)
                .unwrap_or_else(|| fallback.to_string())
                .into()
        };
        StudioLabels {
            lead: text("studio.lead", "短剧工作台"),
            empty_title: text("studio.empty_title", "还没有作品"),
            empty_body: text(
                "studio.empty_body",
                "新建一部作品后，从剧本做到成片。",
            ),
            new_project: text("studio.new_project", "新建短剧"),
            open: text("studio.open", "打开"),
            back: text("studio.back", "返回"),
            episodes: text("studio.episodes", "剧集"),
            library: text("studio.library", "素材库"),
            new_episode: text("studio.new_episode", "新建一集"),
            script: text("studio.script", "剧本"),
            assets: text("studio.assets", "角色与场景"),
            video: text("studio.video", "分镜"),
            export_step: text("studio.export", "成片"),
            save: text("studio.save", "保存"),
            save_continue: text("studio.save_continue", "保存并继续"),
            rewrite: text("studio.rewrite", "改写"),
            extract: text("studio.extract", "整理人物和场景"),
            generate_image: text("studio.generate_image", "生成参考图"),
            generate_all_assets: text(
                "studio.generate_all_assets",
                "生成全部参考图",
            ),
            fill_assets: text("studio.fill_assets", "补齐参考图"),
            generate_video: text("studio.generate_video", "生成这一镜"),
            batch: text("studio.batch", "批量生成"),
            recover: text("studio.recover", "恢复下载"),
            retry_shot: text("studio.retry_shot", "重试"),
            force_new: text("studio.force_new", "重新生成"),
            cancel: text("studio.cancel", "取消"),
            play: text("studio.play", "播放"),
            pause: text("studio.pause", "暂停"),
            preview_video: text("studio.preview_video", "分镜预览"),
            player_loading: text("studio.player_loading", "正在打开预览"),
            player_failed: text(
                "studio.player_failed",
                "这段视频暂时无法在应用内播放",
            ),
            burn_subtitles: text("studio.burn_subtitles", "把字幕写进成片"),
            tasks: text("studio.tasks", "正在生成"),
            balance: text("studio.balance", "余额"),
            sign_in: text("studio.sign_in", "请先登录"),
            no_script: text("studio.no_script", "这一集还没有可读的剧本。"),
            primary: text("studio.primary", "选用"),
            mention: text("studio.mention", "写进这一镜"),
            duration: text("studio.duration", "时长"),
            aspect: text("studio.aspect", "画幅"),
            style: text("studio.style", "风格"),
            status_draft: text("studio.status_draft", "草稿"),
            status_active: text("studio.status_active", "进行中"),
            status_completed: text("studio.status_completed", "已完成"),
            export_run: text("studio.export_run", "合成这一集"),
            missing_ffmpeg: text(
                "studio.missing_ffmpeg",
                "没有找到 ffmpeg，成片会留在队列里。",
            ),
            credits_low: text("studio.credits_low", "积分不足，已停止这一批。"),
            unknown_submit: text(
                "studio.unknown_submit",
                "上次提交没有任务号，不会自动再扣费。",
            ),
            talk: text("studio.talk", "用项目会话改"),
            delete_project: text("studio.delete", "删除"),
            title_hint: text("studio.title_hint", "作品标题"),
            upload: text("studio.upload", "选用电脑里的图"),
            pick_file: text("studio.pick_file", "选择文件"),
            paste_path: text("studio.paste_path", "粘贴路径"),
            path_hint: text("studio.path_hint", "粘贴图片路径"),
            inspector: text("studio.inspector", "属性"),
            hide_inspector: text("studio.hide_inspector", "收起属性"),
            updated: text("studio.updated", "更新"),
            read: text("studio.read", "阅读"),
            edit: text("studio.edit", "编辑"),
            outline: text("studio.outline", "目录"),
            guide_shelf: text("studio.guide_shelf", "从剧本做到成片。"),
            guide_script: text("studio.guide_script", "保存后进入角色与场景。"),
            guide_assets: text("studio.guide_assets", "先补齐参考图。"),
            guide_video: text("studio.guide_video", "先出关键镜，再批量。"),
            guide_export: text("studio.guide_export", "选用镜头后合成这一集。"),
            state_waiting: text("studio.state_waiting", "待生成"),
            state_running: text("studio.state_running", "进行中"),
            state_ready: text("studio.state_ready", "已有这一镜"),
            state_failed: text("studio.state_failed", "没画出来"),
            batch_done: text("studio.batch_done", "已排队"),
            split: text("studio.split", "拆成分镜"),
            confirm: text("studio.confirm", "确认生成"),
            refresh: text("studio.refresh", "刷新"),
            adopt: text("studio.adopt", "用这一条"),
            kind_character: text("studio.kind_character", "角色"),
            kind_scene: text("studio.kind_scene", "场景"),
            kind_prop: text("studio.kind_prop", "道具"),
            kind_other: text("studio.kind_other", "其他"),
            kind_speech: text("studio.kind_speech", "配音"),
            style_ink: text("studio.style_ink", "墨线"),
            style_daylight: text("studio.style_daylight", "日光"),
            style_night: text("studio.style_night", "夜戏"),
            image_model: text("studio.image_model", "图片模型"),
            image_size: text("studio.image_size", "尺寸"),
            video_model: text("studio.video_model", "视频模型"),
            video_resolution: text("studio.video_resolution", "清晰度"),
            text_model: text("studio.text_model", "文本模型"),
            prefs_auto: text("studio.prefs_auto", "自动"),
            prefs_smart: text("studio.prefs_smart", "智能"),
            prefs_image: text("studio.prefs_image", "图片"),
            prefs_video: text("studio.prefs_video", "视频"),
            prefs_aspect: text("studio.prefs_aspect", "选择比例"),
            prefs_hint: text(
                "studio.prefs_hint",
                "已开启自动，比例与模型选项已锁定；提交时使用当前已选配置。",
            ),
            prefs_model_resolution: text(
                "studio.prefs_model_resolution",
                "模型与清晰度",
            ),
            prefs_planning: text("studio.prefs_planning", "写作模型"),
            prefs_customize: text("studio.prefs_customize", "画面设置"),
            prefs_none: text("studio.prefs_none", "未选模型"),
            stage_submit: text("studio.stage_submit", "提交中"),
            stage_poll: text("studio.stage_poll", "生成中"),
            stage_download: text("studio.stage_download", "下载中"),
            stage_save: text("studio.stage_save", "保存中"),
            continue_shot: text("studio.continue_shot", "续"),
            models: text("studio.models", "模型"),
            model_pick: text("studio.model_pick", "选择模型"),
            model_empty: text("studio.model_empty", "暂无可用模型"),
            picture_note: text("studio.picture_note", "画面说明"),
            shot_note: text("studio.shot_note", "镜头说明"),
            sent_prompt: text("studio.sent_prompt", "生成提示词"),
            fail_picture: text("studio.fail_picture", "没画出来"),
            fail_video: text("studio.fail_video", "这一镜没生成"),
            fail_film: text("studio.fail_film", "这一集没合成"),
            state_picture: text("studio.state_picture", "已有参考图"),
            state_drawing: text("studio.state_drawing", "正在画参考图"),
            state_shooting: text("studio.state_shooting", "正在生成这一镜"),
            state_clip: text("studio.state_clip", "已有成片"),
            next_cast: text("studio.next_cast", "人物齐了就可以拆分镜"),
            next_board: text(
                "studio.next_board",
                "先生成一个关键镜，确认后再批量",
            ),
            next_film: text("studio.next_film", "镜头齐了就可以合成这一集"),
            guide_episodes: text("studio.guide_episodes", "还没有一集。"),
            prev_picture: text("studio.prev_picture", "上一张"),
            seconds: text("studio.seconds", "秒"),
            close_preview: text("studio.close_preview", "关闭"),
            export_empty: text("studio.export_empty", "还没有成片"),
            rewrite_saved: text("studio.rewrite_saved", "已另存一版剧本"),
            fault_store: text("studio.fault_store", "没能写入这部作品。"),
            fault_json: text(
                "studio.fault_json",
                "模型返回的内容没法用，请再试一次。",
            ),
            fault_upload: text("studio.fault_upload", "这张图没能加进来。"),
            fault_export: text("studio.fault_export", "还没有可以拼接的镜头。"),
            fault_sensitive: text(
                "studio.fault_sensitive",
                "内容被拦截了，换一句再试。",
            ),
            fault_auth: text(
                "studio.fault_auth",
                "登录已失效，请重新登录后再生成。",
            ),
            fault_cancelled: text("studio.fault_cancelled", "已取消。"),
            fault_download: text(
                "studio.fault_download",
                "成片已经生成，但下载失败，请重试。",
            ),
            picture_kind: text("studio.picture_kind", "参考图"),
            shot_kind: text("studio.shot_kind", "这一镜"),
            shots_unit: text("studio.shots_unit", "镜"),
            next_assets: text("studio.next_assets", "下一步：角色与场景"),
            next_video: text("studio.next_video", "下一步：分镜"),
            next_export: text("studio.next_export", "下一步：成片"),
            goto_script: text("studio.goto_script", "前往剧本"),
            goto_video: text("studio.goto_video", "前往分镜"),
            script_first: text("studio.script_first", "请先完成剧本。"),
            board_first: text("studio.board_first", "请先拆分分镜。"),
            not_ready: text("studio.not_ready", "尚未准备就绪"),
            assets_ready: text("studio.assets_ready", "已就绪"),
            filter_all: text("studio.filter_all", "全部"),
            ref_title: text("studio.ref_title", "参考素材"),
            ref_pending: text("studio.ref_pending", "待图"),
            ref_goto: text("studio.ref_goto", "去生成"),
            ref_remove: text("studio.ref_remove", "移出"),
            ref_add: text("studio.ref_add", "选择素材"),
            ref_sync: text("studio.ref_sync", "同步提及"),
            ref_unbound: text("studio.ref_unbound", "提及未绑"),
            ref_empty: text(
                "studio.ref_empty",
                "这一镜还没有绑定参考。点选角色、场景或道具。",
            ),
            need_ref: text(
                "studio.need_ref",
                "需要至少一个参考素材或视频提示词。",
            ),
            export_pick: text("studio.export_pick", "选用镜头"),
            select_ready: text("studio.select_ready", "全选已生成"),
            clear_pick: text("studio.clear_pick", "清空选择"),
            raw_script: text("studio.raw_script", "故事原文"),
            rewrite_script: text("studio.rewrite_script", "改写剧本"),
            save_raw: text("studio.save_raw", "保存原文"),
            skip_rewrite: text("studio.skip_rewrite", "直接使用原文"),
            extract_characters: text("studio.extract_characters", "提取角色"),
            extract_scenes: text("studio.extract_scenes", "提取场景"),
            extract_props: text("studio.extract_props", "提取道具"),
            extract_all: text("studio.extract_all", "提取全部"),
            batch_characters: text("studio.batch_characters", "批量角色图"),
            batch_scenes: text("studio.batch_scenes", "批量场景图"),
            batch_props: text("studio.batch_props", "批量道具图"),
            add_asset: text("studio.add_asset", "添加"),
            delete_asset: text("studio.delete_asset", "删除"),
            save_notes: text("studio.save_notes", "保存设定"),
            notes_hint: text("studio.notes_hint", "样貌、妆造或场景说明"),
            styling_default: text("studio.styling_default", "默认造型"),
            styling_add: text("studio.styling_add", "新增造型卡"),
            styling_name: text("studio.styling_name", "造型卡名称"),
            voice_title: text("studio.voice_title", "角色音色"),
            voice_upload: text("studio.voice_upload", "上传音色"),
            voice_remove: text("studio.voice_remove", "移除音色"),
            voice_play: text("studio.voice_play", "试听"),
            voice_hint: text(
                "studio.voice_hint",
                "上传 mp3、wav、m4a 或 aac。分镜里用 #角色名 引用。",
            ),
            voice_insert: text("studio.voice_insert", "写入音色"),
            save_shot: text("studio.save_shot", "保存这一镜"),
            regen_prompt: text("studio.regen_prompt", "重写提示词"),
            retry_failed: text("studio.retry_failed", "重试失败镜头"),
            snapshots: text("studio.snapshots", "历史快照"),
            snapshot_save: text("studio.snapshot_save", "保存当前快照"),
            snapshot_restore: text("studio.snapshot_restore", "回滚到此版"),
            snapshot_empty: text("studio.snapshot_empty", "还没有历史快照"),
            export_srt: text("studio.export_srt", "SRT 字幕"),
            export_ass: text("studio.export_ass", "ASS 字幕"),
            export_jianying: text("studio.export_jianying", "导出剪映草稿"),
            mark_complete: text("studio.mark_complete", "标为完成"),
            shot_filter_ready: text("studio.shot_filter_ready", "已生成"),
            name_hint: text("studio.name_hint", "名称"),
            fill_sample: text("studio.fill_sample", "填入示例"),
            styling_look: text("studio.styling_look", "造型说明"),
            save_styling: text("studio.save_styling", "保存造型"),
            look_hint: text("studio.look_hint", "妆造或光影"),
            picture_save: text("studio.picture_save", "保存提示词"),
            picture_regen: text("studio.picture_regen", "重写提示词"),
            shot_story: text("studio.shot_story", "画面描述"),
            shot_mood: text("studio.shot_mood", "氛围"),
            batch_bind: text("studio.batch_bind", "批量绑定"),
            batch_bind_apply: text("studio.batch_bind_apply", "应用到所选分镜"),
            batch_prompts: text("studio.batch_prompts", "补齐提示词"),
            select_all_shots: text("studio.select_all_shots", "全选分镜"),
            select_missing: text("studio.select_missing", "未生成"),
            clear_shots: text("studio.clear_shots", "清空勾选"),
            styling_anchor_ready: text(
                "studio.styling_anchor_ready",
                "已用默认形象锁定五官，只替换妆造。",
            ),
            styling_anchor_pending: text(
                "studio.styling_anchor_pending",
                "先生成默认形象，造型卡会按同一张脸来画。",
            ),
            delete_take: text("studio.delete_take", "删除版本"),
            delete_film: text("studio.delete", "删除"),
            mark_active: text("studio.mark_active", "取消完成"),
            bind_keep: text("studio.bind_keep", "场景保持"),
            bind_clear_scene: text("studio.bind_clear_scene", "清除场景"),
            bind_add: text("studio.bind_add", "加入"),
            bind_remove: text("studio.bind_remove", "移出"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct TierRow {
    tier: flowy_agent::Model,
    locked: bool,
    unavailable: bool,
    pro: bool,
}

const fn tier_key(tier: flowy_agent::Model) -> &'static str {
    match tier {
        flowy_agent::Model::Max => "max",
        flowy_agent::Model::Standard => "standard",
        flowy_agent::Model::Lite
        | flowy_agent::Model::Flex
        | flowy_agent::Model::Local => "lite",
    }
}

fn parse_tier(id: &str) -> Option<flowy_agent::Model> {
    match id {
        "lite" => Some(flowy_agent::Model::Lite),
        "standard" => Some(flowy_agent::Model::Standard),
        "max" => Some(flowy_agent::Model::Max),
        _ => None,
    }
}

fn shelf_stamp(entries: &[OpusLibraryEntry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    for entry in entries {
        entry.opus_id.hash(&mut hasher);
        entry.creation_listed.hash(&mut hasher);
        entry.library_listed.hash(&mut hasher);
        entry.title.hash(&mut hasher);
        entry.updated_unix_ms.hash(&mut hasher);
        matches!(
            entry.availability,
            flowy_creation::OpusAvailability::MissingFolder
        )
        .hash(&mut hasher);
    }
    hasher.finish()
}

fn is_video_rel(rel: &str) -> bool {
    std::path::Path::new(rel)
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("mp4")
                || ext.eq_ignore_ascii_case("webm")
                || ext.eq_ignore_ascii_case("mov")
        })
}

struct ScriptRef {
    opus_id: String,
    folder: String,
    episode_id: String,
    script_rel: String,
    source_rel: Option<String>,
}

enum BrowseKind {
    Image(String),
    Styling(String),
    Voice(String),
}
