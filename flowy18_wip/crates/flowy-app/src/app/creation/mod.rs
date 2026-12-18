//! Creation section host.
//!
//! The view lives in `flowy-create`. This module owns the studio file, enqueues
//! work, and resumes it on a background timer. It does not submit a paid
//! request on the UI thread.

mod apply;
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

use apply::{
    asset_cards, break_storyboard, cancel, create_project, enqueue_batch,
    enqueue_image, enqueue_video, ensure_episode, episode_cards,
    extract_assets, film_cards, find_opus, force_task, insert_mention,
    missing_ffmpeg, open_store, playable, project_cards, queue_film,
    read_script, recover_task, save_script, script_hash, segment_cards,
    set_status, task_cards, upload_image,
};
use pump::{account_snapshot, pump_catalog};

pub(super) enum CreationEvent {
    Continue(String),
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
    style: String,
    notice: String,
    script_generation: u64,
    signed_in: bool,
    balance: Option<i64>,
    image_model: String,
    video_model: String,
    image_choices: Vec<pump::CatalogModel>,
    video_choices: Vec<pump::CatalogModel>,
    dirty: bool,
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
            style: "ink".to_string(),
            notice: String::new(),
            script_generation: 1,
            signed_in: false,
            balance: None,
            image_model: String::new(),
            video_model: String::new(),
            image_choices: Vec::new(),
            video_choices: Vec::new(),
            dirty: true,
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
                    .timer(std::time::Duration::from_secs(4))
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
                    Err(message) => self.notice = message,
                }
            }
            StudioAction::PickAspect(aspect) => self.aspect.clone_from(aspect),
            StudioAction::PickStyle(style) => self.style.clone_from(style),
            StudioAction::OpenEpisode(id) => self.open_episode(id, cx),
            StudioAction::SelectStep(step) => self.step = *step,
            StudioAction::ShowLibrary(library) => self.library = *library,
            StudioAction::SaveScript => self.save(desk, cx),
            StudioAction::Rewrite => {
                if let Some(opus_id) = self.opus_id.clone() {
                    cx.emit(CreationEvent::Continue(opus_id));
                }
            }
            StudioAction::Extract => self.extract(cx),
            StudioAction::BreakStoryboard => self.break_board(cx),
            StudioAction::GenerateImage(id) => self.generate_image(id),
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
                self.image_model.clone_from(model);
            }
            StudioAction::PickVideoModel(model) => {
                self.video_model.clone_from(model);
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
            Err(message) => self.notice = message,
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
            Err(message) => self.notice = message,
        }
    }

    fn extract(&mut self, _cx: &mut Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        let script =
            read_script(std::path::Path::new(&open.folder), &open.script_rel);
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let extracted = self.labels().extract.to_string();
        self.notice = match extract_assets(&store, &script) {
            Ok(count) => Self::counted(count, &extracted),
            Err(message) if message == "script" => {
                self.labels().no_script.to_string()
            }
            Err(message) => message,
        };
    }

    fn break_board(&mut self, _cx: &mut Context<'_, Self>) {
        let Some(open) = self.current_script() else {
            self.notice = self.labels().no_script.to_string();
            return;
        };
        let script =
            read_script(std::path::Path::new(&open.folder), &open.script_rel);
        let Ok(store) = open_store(
            &self.catalog,
            &open.opus_id,
            std::path::Path::new(&open.folder),
        ) else {
            return;
        };
        let split = self.labels().split.to_string();
        self.notice = match break_storyboard(&store, &open.episode_id, &script)
        {
            Ok(count) => Self::counted(count, &split),
            Err(message) if message == "script" => {
                self.labels().no_script.to_string()
            }
            Err(message) => message,
        };
    }

    fn generate_image(&mut self, bible_id: &str) {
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
        let model = if self.image_model.is_empty() {
            "image"
        } else {
            self.image_model.as_str()
        };
        self.notice = enqueue_image(&store, bible_id, model, &self.style)
            .err()
            .unwrap_or_default();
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
                .unwrap_or_default();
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
        let aspect = store.project().ok().flatten().map_or_else(
            || self.aspect.clone(),
            |project| project.aspect_ratio,
        );
        if force {
            self.notice = force_task(&store, id, model, &aspect)
                .err()
                .unwrap_or_default();
            return;
        }
        self.notice =
            enqueue_video(&store, &open.episode_id, id, model, &aspect, false)
                .err()
                .unwrap_or_default();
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
        let aspect = store.project().ok().flatten().map_or_else(
            || self.aspect.clone(),
            |project| project.aspect_ratio,
        );
        let queued = self.labels().batch_done.to_string();
        self.notice =
            match enqueue_batch(&store, &open.episode_id, model, &aspect) {
                Ok(count) => Self::counted(count, &queued),
                Err(message) => message,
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
        self.notice = recover_task(&store, task_id).err().unwrap_or_default();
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
            .unwrap_or_else(|| self.notice.clone());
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
                desk.signed_in = account.0;
                desk.balance = account.1;
                desk.image_choices.clone_from(&account.2);
                desk.video_choices.clone_from(&account.3);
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
                image_choices: choice_cards(&self.image_choices),
                video_choices: choice_cards(&self.video_choices),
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
            assets: text("studio.assets", "资产"),
            video: text("studio.video", "分镜视频"),
            export_step: text("studio.export", "合成导出"),
            save: text("studio.save", "保存"),
            rewrite: text("studio.rewrite", "改写"),
            extract: text("studio.extract", "提取"),
            generate_image: text("studio.generate_image", "生成参考图"),
            generate_video: text("studio.generate_video", "生成视频"),
            batch: text("studio.batch", "批量生成"),
            recover: text("studio.recover", "恢复下载"),
            force_new: text("studio.force_new", "重新生成"),
            cancel: text("studio.cancel", "取消"),
            play: text("studio.play", "播放"),
            burn_subtitles: text("studio.burn_subtitles", "烧录字幕"),
            tasks: text("studio.tasks", "任务"),
            balance: text("studio.balance", "余额"),
            sign_in: text("studio.sign_in", "请先登录"),
            no_script: text("studio.no_script", "这一集还没有可读的剧本。"),
            primary: text("studio.primary", "主视频"),
            mention: text("studio.mention", "插入引用"),
            duration: text("studio.duration", "时长"),
            aspect: text("studio.aspect", "画幅"),
            style: text("studio.style", "风格"),
            status_draft: text("studio.status_draft", "草稿"),
            status_active: text("studio.status_active", "进行中"),
            status_completed: text("studio.status_completed", "已完成"),
            export_run: text("studio.export_run", "拼接成片"),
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
            upload: text("studio.upload", "使用本地图片"),
            path_hint: text("studio.path_hint", "本地图片路径"),
            guide_shelf: text(
                "studio.guide_shelf",
                "先写标题并选定画幅。画幅会跟着整部作品，后面的视频都按它来。",
            ),
            guide_script: text(
                "studio.guide_script",
                "改完这一集剧本后保存。提取资产和拆分镜都从已保存的剧本开始。",
            ),
            guide_assets: text(
                "studio.guide_assets",
                "先提取角色、场景和道具，再生成参考图，或填入本地图片路径后使用。",
            ),
            guide_video: text(
                "studio.guide_video",
                "选中镜头，点名字把参考图写进提示词，再生成这一镜。批量生成会先让你确认数量和余额。",
            ),
            guide_export: text(
                "studio.guide_export",
                "按主视频顺序拼成一集。需要字幕时打开烧录，再用系统播放器审片。",
            ),
            state_waiting: text("studio.state_waiting", "待生成"),
            state_running: text("studio.state_running", "进行中"),
            state_ready: text("studio.state_ready", "已有成片"),
            state_failed: text("studio.state_failed", "失败"),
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
            video_model: text("studio.video_model", "视频模型"),
            stage_submit: text("studio.stage_submit", "提交中"),
            stage_poll: text("studio.stage_poll", "生成中"),
            stage_download: text("studio.stage_download", "下载中"),
            stage_save: text("studio.stage_save", "保存中"),
            continue_shot: text("studio.continue_shot", "续"),
            models: text("studio.models", "模型"),
            model_pick: text("studio.model_pick", "选择模型"),
            model_empty: text("studio.model_empty", "暂无可用模型"),
        }
    }
}

fn choice_cards(
    models: &[pump::CatalogModel],
) -> Vec<flowy_create::ModelChoice> {
    models
        .iter()
        .map(|model| flowy_create::ModelChoice {
            id: model.id.clone().into(),
            name: model.name.clone().into(),
        })
        .collect()
}

struct ScriptRef {
    opus_id: String,
    folder: String,
    episode_id: String,
    script_rel: String,
}
