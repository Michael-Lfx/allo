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
    asset_cards, cancel, create_project, enqueue_batch, enqueue_video,
    ensure_episode, episode_cards, film_cards, find_opus, force_task,
    insert_mention, missing_ffmpeg, open_store, playable, project_cards,
    queue_film, read_script, recover_task, save_script, script_hash,
    segment_cards, set_status, task_cards, upload_image,
};
use ask::{StudioJob, StudioRequest, run as run_read};
use pump::{account_snapshot, pump_catalog};

pub(super) enum CreationEvent {
    #[expect(
        dead_code,
        reason = "navigation still accepts a handoff into the project chat"
    )]
    Continue(String),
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
    busy: bool,
    read_task: Option<gpui::Task<()>>,
    pump_started: bool,
    view: Option<Entity<StudioDesk>>,
    subscription: Option<Subscription>,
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
            busy: false,
            read_task: None,
            pump_started: false,
            view: None,
            subscription: None,
        }
    }

    pub(super) fn needs_locale(&self, i18n: &I18n) -> bool {
        self.i18n
            .as_ref()
            .is_none_or(|current| current.locale() != i18n.locale())
    }

    pub(super) fn install(&mut self, i18n: I18n) {
        self.i18n = Some(i18n);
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
                let resolved =
                    match flowy_agent::resolve_tier(spec.tier, models) {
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
        let route = match flowy_agent::resolve_tier(selected, models) {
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
        let labels = self.labels();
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
        if let Some(view) = &self.view {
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
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(5))
                    .await;
                let catalog = this.update(cx, |desk, _| desk.catalog.clone());
                let Ok(catalog) = catalog else {
                    break;
                };
                cx.background_executor()
                    .spawn(async move {
                        pump_catalog(&catalog);
                    })
                    .await;
                if this
                    .update(cx, |desk, cx| {
                        desk.dirty = true;
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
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
            StudioAction::PickStyle(style) => self.style.clone_from(style),
            StudioAction::OpenEpisode(id) => self.open_episode(id, cx),
            StudioAction::SelectStep(step) => self.step = *step,
            StudioAction::ShowLibrary(library) => self.library = *library,
            StudioAction::SaveScript => self.save(desk, cx),
            StudioAction::Rewrite => self.start_read(StudioJob::Rewrite, cx),
            StudioAction::Extract => self.start_read(StudioJob::Extract, cx),
            StudioAction::BreakStoryboard => {
                self.start_read(StudioJob::Board, cx);
            }
            StudioAction::GenerateImage(id) => self.generate_image(id, cx),
            StudioAction::UploadImage(id) => {
                let path = desk.read(cx).path_text(cx);
                self.upload(id, &path);
            }
            StudioAction::InsertMention(payload) => self.mention(payload),
            StudioAction::GenerateVideo(id) => self.generate_video(id, false),
            StudioAction::BatchVideo => self.batch(),
            StudioAction::AdoptTake(id) => self.adopt(id),
            StudioAction::Recover(id) => self.recover(id),
            StudioAction::ForceNew(id) => self.generate_video(id, true),
            StudioAction::Cancel(id) => self.cancel_task(id),
            StudioAction::Play(rel) => self.play(rel),
            StudioAction::Export => self.export_film(),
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
            StudioAction::ModelMenuChanged => {}
        }
        self.dirty = true;
        cx.notify();
    }

    fn open_episode(&mut self, episode_id: &str, _cx: &mut Context<'_, Self>) {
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
            }
            Err(message) => self.notice = self.speak(&message),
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
                desk.update(cx, StudioDesk::confirm_script);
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
            StudioJob::Board => {
                self.phrase("studio.splitting", "正在用文本模型拆分镜。")
            }
            StudioJob::Rewrite => {
                self.phrase("studio.rewriting", "正在用文本模型改写剧本。")
            }
            StudioJob::Picture => self
                .phrase("studio.picturing", "正在用文本模型写参考图提示词。"),
        };
        let request = StudioRequest {
            catalog: self.catalog.clone(),
            folder: std::path::PathBuf::from(&open.folder),
            opus_id: open.opus_id.clone(),
            episode_id: open.episode_id.clone(),
            script_rel: open.script_rel,
            kind,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: String::new(),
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
                        }
                    }
                    Err(message) => desk.speak(&message),
                };
                desk.dirty = true;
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
        if store.set_aspect(aspect).is_err() {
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
            "unknown" | "unknown_submit" | "submission_unknown" => {
                labels.unknown_submit.to_string()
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

    fn generate_image(&mut self, bible_id: &str, cx: &mut Context<'_, Self>) {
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
            kind: StudioJob::Picture,
            text_model: self.text_model.clone(),
            text_endpoint: self.text_endpoint.clone(),
            bible_id: bible_id.to_string(),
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
        let _ = insert_mention(&store, &open.episode_id, segment_id, name);
    }

    fn generate_video(&mut self, id: &str, force: bool) {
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
        let model = if self.video_model.is_empty() {
            "video"
        } else {
            self.video_model.as_str()
        };
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        if force {
            self.notice =
                force_task(&store, id, model, &aspect, &self.video_resolution)
                    .err()
                    .map_or_default(|message| self.speak(&message));
            return;
        }
        self.notice = enqueue_video(
            &store,
            &open.episode_id,
            id,
            model,
            &aspect,
            &self.video_resolution,
            false,
        )
        .err()
        .map_or_default(|message| self.speak(&message));
    }

    fn batch(&mut self) {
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
        let model = if self.video_model.is_empty() {
            "video"
        } else {
            self.video_model.as_str()
        };
        let aspect = self.chosen_aspect(
            store
                .project()
                .ok()
                .flatten()
                .map(|project| project.aspect_ratio),
        );
        let queued = self.labels().batch_done.to_string();
        self.notice = match enqueue_batch(
            &store,
            &open.episode_id,
            model,
            &aspect,
            &self.video_resolution,
        ) {
            Ok(count) => Self::counted(count, &queued),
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

    fn recover(&mut self, task_id: &str) {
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

    fn play(&self, rel: &str) {
        let Some(open) = self.current_opus() else {
            return;
        };
        if let Some(path) = playable(std::path::Path::new(&open.folder), rel) {
            let _ = open::that(path);
        }
    }

    fn export_film(&mut self) {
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
        self.notice = queue_film(&store, &open.episode_id, self.burn)
            .err()
            .map_or_else(
                || self.notice.clone(),
                |message| self.speak(&message),
            );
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
            title: self
                .opus_id
                .as_deref()
                .and_then(|id| find_opus(&self.catalog, id))
                .map_or_else(String::new, |open| open.title)
                .into(),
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
            script_generation: self.script_generation,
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
                }
                if let Some(script) = self.current_script() {
                    snapshot.script = read_script(
                        std::path::Path::new(&open.folder),
                        &script.script_rel,
                    );
                    snapshot.segments =
                        segment_cards(&store, &script.episode_id);
                    let _ = script_hash(
                        std::path::Path::new(&open.folder),
                        &script.script_rel,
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
        })
    }

    fn counted(count: usize, label: &str) -> String {
        format!("{count} · {label}")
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
            new_project: text("studio.new_project", "新建作品"),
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
            rewrite: text("studio.rewrite", "改写"),
            extract: text("studio.extract", "整理人物和场景"),
            generate_image: text("studio.generate_image", "生成参考图"),
            generate_video: text("studio.generate_video", "生成这一镜"),
            batch: text("studio.batch", "批量生成"),
            recover: text("studio.recover", "恢复下载"),
            force_new: text("studio.force_new", "重新生成"),
            cancel: text("studio.cancel", "取消"),
            play: text("studio.play", "播放"),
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
            title_hint: text("studio.title_hint", "作品标题"),
            upload: text("studio.upload", "选用电脑里的图"),
            path_hint: text("studio.path_hint", "粘贴图片路径"),
            guide_shelf: text(
                "studio.guide_shelf",
                "先写标题并选定画幅。画幅会跟着整部作品，后面的视频都按它来。",
            ),
            guide_script: text(
                "studio.guide_script",
                "改完这一集剧本后保存。整理人物和拆分镜都从已保存的剧本开始。",
            ),
            guide_assets: text(
                "studio.guide_assets",
                "先整理人物和场景，再给每个人画一张参考图。",
            ),
            guide_video: text(
                "studio.guide_video",
                "先生成一个关键镜，确认后再批量。点人物名字可以把 TA 写进这一镜。",
            ),
            guide_export: text(
                "studio.guide_export",
                "按选用的镜头顺序拼成一集。需要字幕时打开「把字幕写进成片」，再用系统播放器审片。",
            ),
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
            guide_episodes: text(
                "studio.guide_episodes",
                "还没有一集。点上面的按钮，从剧本开始这一集。",
            ),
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
            picture_kind: text("studio.picture_kind", "参考图"),
            shot_kind: text("studio.shot_kind", "这一镜"),
            shots_unit: text("studio.shots_unit", "镜"),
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

struct ScriptRef {
    opus_id: String,
    folder: String,
    episode_id: String,
    script_rel: String,
}
