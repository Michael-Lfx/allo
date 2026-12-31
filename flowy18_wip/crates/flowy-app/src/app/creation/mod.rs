//! Video generation host.
//!
//! The view lives in `flowy-create`. Paid requests, polling, ffmpeg, and
//! archive IO run off the GPUI thread. Blocking JWT stays on
//! `spawn_blocking` inside the dedicated tokio runtime.

mod ffmpeg;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use flowy_clip_jobs::{
    ClipStatus, ClipStore, ClipTask, ClipWorker, resume_running,
};
use flowy_create::{
    AgentLine, CampaignCard, ClipView, DramaWorkflow, HubSkillCard, RecentCard,
    ShotCard, SkillCard, TvCard, TvChannel, VideoAction, VideoDesk,
    VideoLabels, VideoMode, VideoPlace, VideoSnapshot, WorkspaceView,
    look_prompt,
};
use flowy_creation::OpusLibraryEntry;
use flowy_i18n::I18n;
use flowy_tv::TvClient;
use flowy_ui::ResolvedTheme;
use flowy_video_player::VideoPlayer;
use flowy_vimax::{
    CreateSession, PipelineBackends, ShotPacketPatch, ShotReviewDecision,
    VimaxService, WorkflowKind,
};
use flowy_vimax_flowy::FlowyBackends;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, Subscription,
    Window, prelude::*,
};

use super::runtime::background_worker::{WorkerFailure, spawn_one_shot};
use ffmpeg::ffmpeg_binary;

pub(super) enum CreationEvent {
    #[expect(
        dead_code,
        reason = "navigation still matches retired creation events"
    )]
    Continue(String),
    #[expect(
        dead_code,
        reason = "navigation still matches retired creation events"
    )]
    DeleteProject(String),
    #[expect(
        dead_code,
        reason = "navigation still matches retired creation events"
    )]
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

type TvRefresh = (
    Vec<CampaignCard>,
    Vec<CampaignCard>,
    Option<Vec<TvCard>>,
    Vec<String>,
    Option<String>,
    bool,
    Vec<TvCard>,
);

pub(super) struct CreationDesk {
    i18n: Option<I18n>,
    catalog: PathBuf,
    video_root: PathBuf,
    snapshot: VideoSnapshot,
    notice: String,
    view: Option<Entity<VideoDesk>>,
    subscription: Option<Subscription>,
    view_observe: Option<Subscription>,
    player: Option<VideoPlayer>,
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    vimax: Option<Arc<VimaxService>>,
    player_tick: bool,
    job_poll: bool,
    hydrated: bool,
    tv_epoch: u64,
    tv_inflight: bool,
    tv_loaded: bool,
    tv_retry_at: Option<Instant>,
    carousel_loaded: bool,
    models_inflight: bool,
    plaza_watch: bool,
    carousel_watch: bool,
    job_cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl EventEmitter<CreationEvent> for CreationDesk {}

impl CreationDesk {
    pub(super) fn new() -> Self {
        Self {
            i18n: None,
            catalog: PathBuf::new(),
            video_root: PathBuf::new(),
            snapshot: VideoSnapshot::default(),
            notice: String::new(),
            view: None,
            subscription: None,
            view_observe: None,
            player: None,
            runtime: None,
            vimax: None,
            player_tick: false,
            job_poll: false,
            hydrated: false,
            tv_epoch: 0,
            tv_inflight: false,
            tv_loaded: false,
            tv_retry_at: None,
            carousel_loaded: false,
            models_inflight: false,
            plaza_watch: false,
            carousel_watch: false,
            job_cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub(super) fn needs_locale(&self, i18n: &I18n) -> bool {
        self.i18n
            .as_ref()
            .is_none_or(|current| current.locale() != i18n.locale())
    }

    pub(super) fn install(&mut self, i18n: I18n) {
        self.i18n = Some(i18n);
        self.relocalize_notice();
    }

    #[expect(
        clippy::unused_self,
        reason = "render still syncs the retired creation model tier"
    )]
    pub(super) const fn sync_text_tier(
        &self,
        _selected: flowy_agent::Model,
        _models: &[flowy_agent::CatalogModel],
        _effective: u8,
    ) {
    }

    pub(super) fn open_from_library(
        &mut self,
        catalog: PathBuf,
        _opus_id: String,
        _cx: &Context<'_, Self>,
    ) {
        self.catalog = catalog;
        self.snapshot.place = VideoPlace::Home;
        self.notice.clear();
    }

    #[expect(
        clippy::unused_self,
        reason = "library overlays still close a retired creation project"
    )]
    pub(super) const fn leave_if_open(&self, _opus_id: &str) {}

    pub(super) fn model_menu_scope(
        &self,
        cx: &gpui::App,
    ) -> Option<&'static str> {
        self.view
            .as_ref()
            .and_then(|view| view.read(cx).popup_scope())
    }

    pub(super) fn close_model_menu(&self, cx: &mut Context<'_, Self>) {
        if let Some(view) = &self.view {
            view.update(cx, |desk, cx| {
                desk.close_menus(cx);
            });
        }
    }

    pub(super) fn show(
        &mut self,
        _entries: Vec<OpusLibraryEntry>,
        theme: ResolvedTheme,
        ui: flowy_ui::UiContext,
        catalog: PathBuf,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        self.catalog = catalog;
        self.ensure_roots();
        self.ensure_runtime();
        if !self.hydrated {
            self.load_draft();
            self.refresh_local_lists();
            self.resume_clips(cx);
            self.refresh_tv_bg(cx);
            self.load_models_bg(cx);
            self.start_plaza_watch(cx);
            self.start_carousel_watch(cx);
            self.hydrated = true;
        } else if self.snapshot.place == VideoPlace::Home {
            self.retry_empty_plaza(cx);
            self.retry_empty_models(cx);
            self.start_plaza_watch(cx);
            self.start_carousel_watch(cx);
        }
        self.ensure_view(theme, ui, window, cx);
        if let Some(view) = self.view.clone() {
            if self.snapshot.place == VideoPlace::Home {
                let live = view.read(cx).draft_text(cx);
                if live != self.snapshot.draft {
                    self.snapshot.draft = live;
                    self.apply_slash_workflow();
                    self.save_draft();
                }
            }
            let snapshot = self.filled_snapshot();
            view.update(cx, |desk, cx| {
                desk.set_snapshot(snapshot, window, cx);
            });
            view.into_any_element()
        } else {
            gpui::div().into_any_element()
        }
    }

    fn ensure_roots(&mut self) {
        if let Some(creation) = self.catalog.parent()
            && let Some(root) = creation.parent()
        {
            self.video_root = root.join("video");
            let _ = flowy_core::fs::create_dir_all(&self.video_root);
            let _ = flowy_core::fs::create_dir_all(
                self.video_root.join("voice-bank"),
            );
            let _ = flowy_core::fs::create_dir_all(
                self.video_root.join("vimax").join("skills").join("user"),
            );
            let _ = flowy_core::fs::create_dir_all(
                self.video_root.join("vimax").join("skills").join("hub"),
            );
        }
    }

    fn ensure_runtime(&mut self) {
        if self.runtime.is_some() && self.vimax.is_some() {
            return;
        }
        if self.runtime.is_none() {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_time()
                .thread_name("vid-tokio")
                .build()
                .ok();
            self.runtime = runtime.map(Arc::new);
        }
        if self.vimax.is_none() {
            let service =
                Arc::new(VimaxService::new(&self.video_root, self.ffmpeg()));
            let _ = service.interrupt_all();
            self.vimax = Some(service);
        }
        let store = ClipStore::new(&self.video_root);
        let _ = resume_running(&store);
    }

    fn vimax(&self) -> Arc<VimaxService> {
        self.vimax.clone().unwrap_or_else(|| {
            Arc::new(VimaxService::new(&self.video_root, self.ffmpeg()))
        })
    }

    fn ffmpeg(&self) -> Option<PathBuf> {
        self.catalog
            .parent()
            .and_then(Path::parent)
            .and_then(ffmpeg_binary)
    }

    fn token(&self) -> Option<String> {
        let root = self.catalog.parent()?.parent()?;
        flowy_auth::SessionStore::new(root.to_path_buf())
            .load()
            .map(|session| session.access_token)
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
                cx.new(|cx| VideoDesk::new(labels, theme, ui, window, cx));
            self.subscription =
                Some(cx.subscribe(&view, |this, desk, action, cx| {
                    this.on_action(desk, action, cx);
                }));
            self.view_observe = Some(cx.observe(&view, |_, _, cx| cx.notify()));
            self.view = Some(view);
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

    fn on_action(
        &mut self,
        desk: Entity<VideoDesk>,
        action: &VideoAction,
        cx: &mut Context<'_, Self>,
    ) {
        match action {
            VideoAction::SetMode(mode) => {
                self.snapshot.mode = *mode;
                self.save_draft();
            }
            VideoAction::SetWorkflow(workflow) => {
                self.snapshot.workflow = *workflow;
                self.save_draft();
            }
            VideoAction::SetTab(tab) => self.snapshot.tab = *tab,
            VideoAction::SetChannel(channel) => {
                if *channel == TvChannel::Mine && self.token().is_none() {
                    self.notice = self.t("video.login_required");
                } else {
                    self.snapshot.channel = *channel;
                    self.tv_loaded = false;
                    self.refresh_tv_bg(cx);
                }
            }
            VideoAction::SetLook(look) => {
                self.snapshot.look = look_prompt(look);
                self.save_draft();
            }
            VideoAction::SetAspect(aspect) => {
                self.snapshot.aspect.clone_from(aspect);
                self.snapshot.auto_plan = false;
                self.save_draft();
            }
            VideoAction::SetDuration(duration) => {
                self.snapshot.duration = *duration;
                self.save_draft();
            }
            VideoAction::SetResolution(resolution) => {
                self.snapshot.resolution.clone_from(resolution);
                self.snapshot.auto_plan = false;
                self.save_draft();
            }
            VideoAction::SetLlmModel(model) => {
                self.snapshot.llm_model.clone_from(model);
                self.snapshot.auto_plan = false;
                self.save_draft();
            }
            VideoAction::SetImageModel(model) => {
                self.snapshot.image_model.clone_from(model);
                self.snapshot.media_kind = "image".into();
                self.snapshot.auto_plan = false;
                self.save_draft();
            }
            VideoAction::SetVideoModel(model) => {
                self.snapshot.video_model.clone_from(model);
                self.snapshot.media_kind = "video".into();
                self.snapshot.auto_plan = false;
                self.snapshot.duration = clamp_duration(
                    &self.snapshot.video_model,
                    self.snapshot.duration,
                );
                self.save_draft();
            }
            VideoAction::SetMediaKind(kind) => {
                self.snapshot.media_kind.clone_from(kind);
                self.save_draft();
            }
            VideoAction::ToggleAutoPlan => {
                self.snapshot.auto_plan = !self.snapshot.auto_plan;
                self.save_draft();
            }
            VideoAction::SetSkill(skill) => {
                if let Some(index) = self
                    .snapshot
                    .skill_ids
                    .iter()
                    .position(|item| item == skill)
                {
                    self.snapshot.skill_ids.remove(index);
                } else {
                    self.snapshot.skill_ids.push(skill.clone());
                }
                self.snapshot.skill = self
                    .snapshot
                    .skill_ids
                    .first()
                    .cloned()
                    .unwrap_or_default();
                self.save_draft();
            }
            VideoAction::SetSkillTab(tab) => {
                self.snapshot.skill_tab.clone_from(tab);
                if self.snapshot.skill_tab == "hub"
                    || self.snapshot.skill_tab == "mine"
                {
                    self.refresh_skill_hub(cx);
                }
            }
            VideoAction::CreateSkill => self.create_skill(desk, cx),
            VideoAction::ImportSkill => Self::import_skill(cx),
            VideoAction::DeleteSkill(id) => {
                let _ = flowy_vimax::delete_skill(&self.video_root, id);
                self.snapshot.skill_ids.retain(|item| item != id);
                self.refresh_local_lists();
            }
            VideoAction::PublishSkill(id) => self.publish_skill(id, cx),
            VideoAction::InstallHubSkill(id) => self.install_hub_skill(*id, cx),
            VideoAction::LikeHubSkill(id, liked) => {
                self.like_hub_skill(*id, *liked, cx);
            }
            VideoAction::UnpublishHubSkill(id) => {
                if let Some(token) = self.token() {
                    let _ = TvClient::new(Some(token)).skill_unpublish(*id);
                }
                self.refresh_skill_hub(cx);
            }
            VideoAction::SetRenderMode(mode) => {
                self.snapshot.render_mode.clone_from(mode);
                if let Some(workspace) = &self.snapshot.workspace {
                    let _ = self.vimax().set_render_mode(&workspace.id, mode);
                }
            }
            VideoAction::PersistDraft(draft) => {
                if draft.trim().is_empty() {
                    self.snapshot.document_name.clear();
                }
                self.snapshot.draft.clone_from(draft);
                self.snapshot.draft_epoch =
                    self.snapshot.draft_epoch.saturating_add(1);
                self.apply_slash_workflow();
                self.save_draft();
            }
            VideoAction::Submit => self.submit(desk, cx),
            VideoAction::BackHome => {
                self.snapshot.draft = desk.read(cx).draft_text(cx);
                self.snapshot.draft_epoch =
                    self.snapshot.draft_epoch.saturating_add(1);
                self.save_draft();
                self.snapshot.place = VideoPlace::Home;
                self.snapshot.clip = None;
                self.snapshot.workspace = None;
                self.snapshot.tv_detail = None;
                self.snapshot.player_fullscreen = false;
            }
            VideoAction::OpenClip(id) | VideoAction::OpenRecent(id) => {
                self.open_recent(id, cx);
            }
            VideoAction::OpenSession(id) => self.open_session(id, cx),
            VideoAction::Plan => self.run_plan(cx),
            VideoAction::Render => self.run_render(cx),
            VideoAction::Continue => self.run_continue(cx),
            VideoAction::PlayPause => self.toggle_player(cx),
            VideoAction::Seek(position) => self.seek_player(*position),
            VideoAction::SeekRatio(ratio) => {
                let duration = self.snapshot.player_duration_ms;
                let position =
                    ((*ratio).clamp(0.0, 1.0) * duration as f32) as u64;
                self.seek_player(position);
            }
            VideoAction::SetVolume(volume) => self.set_player_volume(*volume),
            VideoAction::ToggleMute => self.toggle_mute(),
            VideoAction::ToggleFullscreen => {
                self.snapshot.player_fullscreen =
                    !self.snapshot.player_fullscreen;
            }
            VideoAction::Refresh => {
                self.refresh_current();
                self.tv_loaded = false;
                self.refresh_tv_bg(cx);
            }
            VideoAction::ShotPrev => self.step_shot(-1),
            VideoAction::ShotNext => self.step_shot(1),
            VideoAction::CloseTv => self.snapshot.tv_detail = None,
            VideoAction::DeleteTv(id) => self.delete_tv(*id, cx),
            VideoAction::SelectTake(take) => {
                self.select_take(take);
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    self.open_session(&id, cx);
                }
            }
            VideoAction::Cancel => {
                self.cancel_current();
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    self.open_session(&id, cx);
                }
            }
            VideoAction::ReviewApprove | VideoAction::ApproveShot => {
                self.review(ShotReviewDecision::Approve);
            }
            VideoAction::ReviewContinuous => {
                self.review(ShotReviewDecision::SwitchToContinuous);
            }
            VideoAction::ReviewPause => {
                self.review(ShotReviewDecision::Stop);
            }
            VideoAction::SelectShot(idx) => {
                if let Some(workspace) = &mut self.snapshot.workspace {
                    workspace.selected_shot = *idx;
                }
            }
            VideoAction::PatchPrompt(prompt) => {
                self.patch_prompt(prompt);
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    self.open_session(&id, cx);
                }
            }
            VideoAction::Retake => self.retake(cx),
            VideoAction::Publish => self.publish(cx, None),
            VideoAction::SubmitCampaign(session) => {
                self.publish_session(
                    session,
                    cx,
                    Some(self.snapshot.campaign_id),
                );
            }
            VideoAction::Like(id) => self.like(*id, cx),
            VideoAction::Remix(id) => self.remix(*id, cx),
            VideoAction::OpenTv(id) => self.open_tv(*id, cx),
            VideoAction::TvPrev => self.step_tv(-1, cx),
            VideoAction::TvNext => self.step_tv(1, cx),
            VideoAction::OpenCampaign(id) => self.open_campaign(*id, cx),
            VideoAction::DeleteSession(id) => self.delete_session(id),
            VideoAction::DeleteClip(id) => self.delete_clip(id),
            VideoAction::RegenerateClip => self.regenerate_clip(cx),
            VideoAction::OpenClipFolder => self.open_clip_folder(),
            VideoAction::Export => self.export_current(cx),
            VideoAction::Rename(title) => self.rename(title),
            VideoAction::ToggleRail => {
                self.snapshot.rail_open = !self.snapshot.rail_open;
            }
            VideoAction::ImportArchive => self.import_archive(cx),
            VideoAction::PickReference => self.pick_reference(cx, false),
            VideoAction::BindShotRef => self.pick_reference(cx, true),
            VideoAction::UnbindShotRef(path) => {
                self.unbind_shot_ref(path);
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    self.open_session(&id, cx);
                }
            }
            VideoAction::CancelClip => self.cancel_clip(),
            VideoAction::RetakeFollowing => self.retake_following(cx),
            VideoAction::InsertMention(index) => {
                self.insert_mention(desk, *index, false, cx);
            }
            VideoAction::InsertShotMention(index) => {
                self.insert_mention(desk, *index, true, cx);
            }
            VideoAction::SetRailWidth(width) => {
                self.snapshot.rail_width = width.clamp(240.0, 520.0);
            }
            VideoAction::OpenUrl(url) => Self::open_url(url),
            VideoAction::RemoveReference(index) => {
                let idx = usize::try_from(*index).unwrap_or(usize::MAX);
                if idx < self.snapshot.references.len() {
                    self.snapshot.references.remove(idx);
                    self.snapshot.draft = retarget_mentions_after_remove(
                        &self.snapshot.draft,
                        idx,
                        self.snapshot.references.len() + 1,
                    );
                    self.snapshot.draft_epoch =
                        self.snapshot.draft_epoch.saturating_add(1);
                    self.save_draft();
                }
            }
            VideoAction::SetTvQuery(query) => {
                if self.snapshot.tv_query == *query {
                    return;
                }
                self.snapshot.tv_query.clone_from(query);
                self.snapshot.tv_page = 1;
                self.tv_loaded = false;
                self.refresh_tv_bg(cx);
            }
            VideoAction::RefreshSkillHub => self.refresh_skill_hub(cx),
            VideoAction::PopSkill => {
                self.snapshot.skill_ids.pop();
                self.snapshot.skill = self
                    .snapshot
                    .skill_ids
                    .first()
                    .cloned()
                    .unwrap_or_default();
                self.save_draft();
            }
            VideoAction::SetTvSort(sort) => {
                self.snapshot.tv_sort.clone_from(sort);
                self.snapshot.tv_page = 1;
                self.tv_loaded = false;
                self.refresh_tv_bg(cx);
            }
            VideoAction::LoadMoreTv => {
                self.snapshot.tv_page = self.snapshot.tv_page.saturating_add(1);
                self.refresh_tv_bg(cx);
            }
            VideoAction::SetCampaignEnded(ended) => {
                self.snapshot.campaign_ended = *ended;
                self.tv_loaded = false;
                self.refresh_tv_bg(cx);
            }
            VideoAction::DeleteRecent(id, kind) => {
                if !self.snapshot.confirm_delete {
                    self.snapshot.confirm_delete = true;
                    self.notice = self.t("video.confirm_delete");
                    return;
                }
                self.snapshot.confirm_delete = false;
                if kind == "clip" {
                    self.delete_clip(id);
                } else {
                    self.delete_session(id);
                    self.snapshot.place = VideoPlace::Home;
                }
            }
            VideoAction::CopyClipPrompt => {
                if let Some(clip) = &self.snapshot.clip {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                        clip.prompt.clone(),
                    ));
                }
            }
            VideoAction::SelectFilm(version) => {
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    let _ = self.vimax().select_film(&id, *version);
                    self.open_session(&id, cx);
                }
            }
            VideoAction::PatchShotDuration(duration) => {
                self.patch_shot_duration(*duration);
                if let Some(id) =
                    self.snapshot.workspace.as_ref().map(|item| item.id.clone())
                {
                    self.open_session(&id, cx);
                }
            }
            VideoAction::SetFps(fps) => {
                self.snapshot.fps = *fps;
                self.save_draft();
            }
            VideoAction::PatchBrief(brief) => {
                if let Some(workspace) = &mut self.snapshot.workspace {
                    workspace.brief.clone_from(brief);
                }
            }
            VideoAction::SaveWorkspaceSettings => {
                self.save_workspace_settings();
            }
        }
        self.push_view(cx);
    }

    fn push_view(&self, cx: &mut Context<'_, Self>) {
        let Some(view) = self.view.clone() else {
            cx.notify();
            return;
        };
        let snapshot = self.filled_snapshot();
        view.update(cx, |desk, cx| {
            desk.sync_background(snapshot, cx);
        });
    }

    fn apply_slash_workflow(&mut self) {
        let draft = self.snapshot.draft.trim();
        if let Some(rest) = draft.strip_prefix('/') {
            let token = rest.split_whitespace().next().unwrap_or("");
            self.snapshot.workflow = match token {
                "script" | "剧本" => DramaWorkflow::Script,
                "novel" | "小说" => DramaWorkflow::Novel,
                _ => DramaWorkflow::Idea,
            };
        }
    }

    fn submit(&mut self, desk: Entity<VideoDesk>, cx: &mut Context<'_, Self>) {
        let draft = desk.read(cx).draft_text(cx);
        self.snapshot.draft.clone_from(&draft);
        self.apply_slash_workflow();
        if draft.trim().is_empty() {
            self.notice = self.t("video.empty_brief");
            return;
        }
        if self.token().is_none() {
            self.notice = self.t("video.login_required");
            return;
        }
        if self.snapshot.mode == VideoMode::Clip
            && self.snapshot.video_model.trim().is_empty()
            && pick_default_video(&self.snapshot.models_video).is_none()
        {
            self.notice = self.t("video.model_missing");
            Self::open_prefs(desk, cx);
            return;
        }
        if self.snapshot.mode == VideoMode::Drama
            && self.snapshot.llm_model.trim().is_empty()
        {
            self.notice = self.t("video.model_missing");
            Self::open_prefs(desk, cx);
            return;
        }
        match self.snapshot.mode {
            VideoMode::Clip => self.start_clip(draft, cx),
            VideoMode::Drama => self.start_drama(draft, cx),
        }
    }

    fn start_clip(&mut self, prompt: String, cx: &mut Context<'_, Self>) {
        let store = ClipStore::new(&self.video_root);
        let Some(model) = (if self.snapshot.video_model.is_empty() {
            pick_default_video(&self.snapshot.models_video)
        } else {
            Some(self.snapshot.video_model.clone())
        }) else {
            self.notice = self.t("video.model_missing");
            return;
        };
        let prompt = compose_clip_prompt(
            &materialize_mentions(&prompt),
            &look_prompt(&self.snapshot.look),
        );
        let mut task = ClipTask::draft(
            prompt,
            model,
            self.snapshot.duration,
            request_aspect(&self.snapshot.aspect),
        );
        task.resolution.clone_from(&self.snapshot.resolution);
        task.reference_paths.clone_from(&self.snapshot.references);
        let Ok(task) = store.enqueue(task) else {
            self.notice = self.t("video.clip_failed");
            return;
        };
        self.snapshot.place = VideoPlace::Clip;
        self.snapshot.clip = Some(clip_view(&task));
        self.start_job_poll(cx);
        let token = self.token().unwrap_or_default();
        let video_root = self.video_root.clone();
        let task_id = task.id;
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "clip-run",
            move || {
                run_blocking(runtime, move || {
                    let store = ClipStore::new(video_root);
                    ClipWorker::new(store, token).run(&task_id)
                })
            },
            |_| Err("clip worker failed".into()),
            |this, result, cx| {
                match result {
                    Ok(task) => {
                        this.snapshot.clip = Some(clip_view(&task));
                        if task.status == ClipStatus::Succeeded {
                            this.open_player(&task.media_path, cx);
                        } else if task.status == ClipStatus::Failed {
                            this.notice = this.classify_error(
                                task.error.as_deref().unwrap_or(""),
                            );
                        }
                    }
                    Err(error) => this.notice = this.classify_error(&error),
                }
                this.refresh_local_lists();
                cx.notify();
            },
        );
    }

    fn start_drama(&mut self, draft: String, cx: &mut Context<'_, Self>) {
        let service = self.vimax();
        let workflow = match self.snapshot.workflow {
            DramaWorkflow::Idea => WorkflowKind::Idea2Video,
            DramaWorkflow::Script => WorkflowKind::Script2Video,
            DramaWorkflow::Novel => WorkflowKind::Novel2Video,
        };
        let source = draft.clone();
        let created = service.create_session(CreateSession {
            workflow,
            title: String::new(),
            idea: if workflow == WorkflowKind::Idea2Video {
                draft.clone()
            } else {
                String::new()
            },
            script: if workflow == WorkflowKind::Script2Video {
                draft.clone()
            } else {
                String::new()
            },
            novel_text: if workflow == WorkflowKind::Novel2Video {
                draft
            } else {
                String::new()
            },
            user_requirement: append_image_legend(
                &materialize_mentions(&source),
                &self.snapshot.references,
            ),
            style: look_prompt(&self.snapshot.look),
            aspect_ratio: request_aspect(&self.snapshot.aspect),
            llm_model: self.snapshot.llm_model.clone(),
            image_model: self.snapshot.image_model.clone(),
            video_model: self.snapshot.video_model.clone(),
            resolution: self.snapshot.resolution.clone(),
            render_mode: self.snapshot.render_mode.clone(),
            auto_plan: self.snapshot.auto_plan,
            vertical_skill_ids: if self.snapshot.skill_ids.is_empty() {
                if self.snapshot.skill.trim().is_empty() {
                    Vec::new()
                } else {
                    vec![self.snapshot.skill.clone()]
                }
            } else {
                self.snapshot.skill_ids.clone()
            },
            target_duration_secs: None,
            fps: self.snapshot.fps,
        });
        let Ok(record) = created else {
            self.notice = self.t("video.clip_failed");
            return;
        };
        let _ = flowy_vimax::store_uploads(
            Path::new(&record.working_dir),
            &self.snapshot.references,
        );
        self.open_session(&record.session_id, cx);
        if self.snapshot.auto_plan {
            self.run_plan(cx);
        }
    }

    fn run_plan(&mut self, cx: &mut Context<'_, Self>) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        let token = self.token().unwrap_or_default();
        let service = self.vimax();
        let session_id = workspace.id;
        let references = self.snapshot.references.clone();
        let runtime = self.runtime.clone();
        self.job_cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let cancel = self.job_cancel.clone();
        self.start_job_poll(cx);
        self.spawn_job(
            cx,
            "vimax-plan",
            move || {
                run_blocking(runtime, move || {
                    let record = service
                        .get_session(&session_id)
                        .map_err(|e| e.to_string())?;
                    let _ = flowy_vimax::store_uploads(
                        Path::new(&record.working_dir),
                        &references,
                    );
                    let backends = FlowyBackends::new(
                        token,
                        record.session_id.clone(),
                        record.llm_model.clone(),
                        record.image_model.clone(),
                        record.video_model.clone(),
                        record.aspect_ratio.clone(),
                        record.resolution,
                    )
                    .with_cancel(cancel);
                    let pipeline = PipelineBackends {
                        chat: &backends,
                        image: &backends,
                        video: &backends,
                    };
                    service
                        .plan(&session_id, &pipeline)
                        .map_err(|error| error.to_string())?;
                    let _ = references;
                    Ok(session_id)
                })
            },
            |_| Err("plan worker failed".into()),
            |this, result, cx| {
                match result {
                    Ok(id) => this.open_session(&id, cx),
                    Err(error) => this.notice = this.classify_error(&error),
                }
                cx.notify();
            },
        );
    }

    fn run_render(&mut self, cx: &mut Context<'_, Self>) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        if self.ffmpeg().is_none() {
            self.notice = self.t("video.ffmpeg_missing");
            if workspace.shots.len() > 1 {
                return;
            }
        }
        let token = self.token().unwrap_or_default();
        let service = self.vimax();
        let session_id = workspace.id;
        let runtime = self.runtime.clone();
        self.job_cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let cancel = self.job_cancel.clone();
        self.start_job_poll(cx);
        self.spawn_job(
            cx,
            "vimax-render",
            move || {
                run_blocking(runtime, move || {
                    let record = service
                        .get_session(&session_id)
                        .map_err(|e| e.to_string())?;
                    let backends = FlowyBackends::new(
                        token,
                        record.session_id.clone(),
                        record.llm_model.clone(),
                        record.image_model.clone(),
                        record.video_model.clone(),
                        record.aspect_ratio.clone(),
                        record.resolution,
                    )
                    .with_cancel(cancel);
                    let pipeline = PipelineBackends {
                        chat: &backends,
                        image: &backends,
                        video: &backends,
                    };
                    service
                        .render(&session_id, &pipeline)
                        .map(|path| path.to_string_lossy().into_owned())
                        .map_err(|error| error.to_string())
                })
            },
            |_| Err("render worker failed".into()),
            |this, result, cx| {
                match result {
                    Ok(path) => {
                        if let Some(workspace) = &this.snapshot.workspace {
                            this.open_session(&workspace.id.clone(), cx);
                        }
                        this.open_player(&path, cx);
                    }
                    Err(error) => this.notice = this.classify_error(&error),
                }
                cx.notify();
            },
        );
    }

    fn run_continue(&mut self, cx: &mut Context<'_, Self>) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        let empty = workspace.shots.is_empty();
        if empty {
            self.run_plan(cx);
            return;
        }
        self.run_render(cx);
    }

    fn refresh_local_lists(&mut self) {
        self.snapshot.signed_in = self.token().is_some();
        self.snapshot.ffmpeg_ready = self.ffmpeg().is_some();
        self.snapshot.notice = self.notice.clone();
        self.snapshot.skill_catalog =
            flowy_vimax::list_skill_catalog(&self.video_root)
                .into_iter()
                .map(|skill| SkillCard {
                    id: skill.id,
                    name: skill.name,
                    display_name: skill.display_name,
                    description: skill.description,
                    source: skill.source,
                })
                .collect();
        self.snapshot.skills = self
            .snapshot
            .skill_catalog
            .iter()
            .map(|skill| skill.display_name.clone())
            .collect();
        let mut recent = Vec::new();
        let mut succeeded = Vec::new();
        if let Ok(sessions) = self.vimax().list_sessions() {
            for session in sessions {
                let card = RecentCard {
                    id: session.session_id,
                    title: session.title,
                    kind: "drama".into(),
                    status: session.status.as_str().into(),
                    cover: session.cover_path,
                };
                if session.status == flowy_vimax::RunStatus::Succeeded {
                    succeeded.push(card.clone());
                }
                recent.push(card);
            }
        }
        if let Ok(tasks) = ClipStore::new(&self.video_root).list() {
            for task in tasks {
                let cover = clip_cover(&task.media_path);
                recent.push(RecentCard {
                    id: task.id,
                    title: task.prompt.chars().take(24).collect(),
                    kind: "clip".into(),
                    status: format!("{:?}", task.status).to_lowercase(),
                    cover,
                });
            }
        }
        recent.sort_by(|left, right| right.id.cmp(&left.id));
        self.snapshot.recent = recent;
        self.snapshot.succeeded_sessions = succeeded;
    }

    fn spawn_job<T, W, F, A>(
        &mut self,
        cx: &mut Context<'_, Self>,
        thread_name: &'static str,
        work: W,
        on_failure: F,
        apply: A,
    ) where
        T: Send + 'static,
        W: FnOnce() -> T + Send + 'static,
        F: FnOnce(WorkerFailure) -> T + 'static,
        A: FnOnce(&mut Self, T, &mut Context<'_, Self>) + 'static,
    {
        // GPUI cancels a Task as soon as it is dropped. Keep the poller alive
        // so plaza, clip, and plan results can land on the desk.
        if let Some(task) =
            spawn_one_shot(self, cx, thread_name, work, on_failure, apply)
        {
            task.detach();
        }
    }

    fn retry_empty_plaza(&mut self, cx: &mut Context<'_, Self>) {
        if self.tv_inflight || (self.tv_loaded && self.carousel_loaded) {
            return;
        }
        if self.tv_retry_at.is_some_and(|when| Instant::now() < when) {
            return;
        }
        self.refresh_tv_bg(cx);
    }

    fn start_plaza_watch(&mut self, cx: &Context<'_, Self>) {
        if self.plaza_watch {
            return;
        }
        self.plaza_watch = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let keep = this
                    .update(cx, |desk, cx| {
                        if desk.snapshot.place != VideoPlace::Home {
                            return false;
                        }
                        desk.retry_empty_plaza(cx);
                        desk.retry_empty_models(cx);
                        !desk.tv_loaded
                            || !desk.carousel_loaded
                            || (desk.token().is_some()
                                && desk.snapshot.models_video.is_empty())
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
            let _ = this.update(cx, |desk, _| {
                desk.plaza_watch = false;
            });
        })
        .detach();
    }

    fn start_carousel_watch(&mut self, cx: &Context<'_, Self>) {
        if self.carousel_watch {
            return;
        }
        self.carousel_watch = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(4)).await;
                let keep = this
                    .update(cx, |desk, cx| {
                        if desk.snapshot.place != VideoPlace::Home {
                            return false;
                        }
                        if desk.snapshot.campaigns.len() > 1
                            && let Some(view) = &desk.view
                        {
                            view.update(cx, |desk, cx| {
                                desk.advance_carousel(cx);
                            });
                        }
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
            let _ = this.update(cx, |desk, _| {
                desk.carousel_watch = false;
            });
        })
        .detach();
    }

    fn open_prefs(desk: Entity<VideoDesk>, cx: &mut Context<'_, Self>) {
        desk.update(cx, |desk, cx| {
            desk.open_prefs(cx);
        });
    }

    fn retry_empty_models(&mut self, cx: &mut Context<'_, Self>) {
        if self.models_inflight
            || self.token().is_none()
            || !self.snapshot.models_video.is_empty()
        {
            return;
        }
        self.load_models_bg(cx);
    }

    fn refresh_tv_bg(&mut self, cx: &mut Context<'_, Self>) {
        self.tv_epoch = self.tv_epoch.saturating_add(1);
        self.tv_inflight = true;
        let epoch = self.tv_epoch;
        let token = self.token();
        let channel = self.snapshot.channel;
        let apply_channel = channel;
        let keyword = self.snapshot.tv_query.clone();
        let sort = if self.snapshot.tv_sort.trim().is_empty() {
            "publishedAtDesc".to_string()
        } else {
            self.snapshot.tv_sort.clone()
        };
        let page = self.snapshot.tv_page.max(1);
        let include_ended = self.snapshot.campaign_ended;
        self.spawn_job(
            cx,
            "tv-refresh",
            move || -> Result<TvRefresh, String> {
                let carousel_client = TvClient::new(token.clone());
                let campaign_client = TvClient::new(token.clone());
                let list_client = TvClient::new(token.clone());
                let skill_client = TvClient::new(token.clone());
                let featured_client = TvClient::new(token.clone());
                let skill_token = token.clone();
                let (carousel, campaign_list, list, skills, featured) =
                    std::thread::scope(|scope| {
                        let carousel =
                            scope.spawn(move || carousel_client.carousel());
                        let campaigns = scope.spawn(move || {
                            campaign_client
                                .campaigns_query_page(include_ended, page)
                        });
                        let featured = scope
                            .spawn(move || featured_client.list_featured());
                        let list = scope.spawn(move || {
                            let workflow = match channel {
                                TvChannel::Idea => Some("idea2video"),
                                TvChannel::Script => Some("script2video"),
                                TvChannel::Novel => Some("novel2video"),
                                TvChannel::Campaign
                                | TvChannel::All
                                | TvChannel::Mine => None,
                            };
                            if channel == TvChannel::Mine {
                                list_client.mine_query(
                                    Some(keyword.as_str()),
                                    &sort,
                                    page,
                                )
                            } else if channel == TvChannel::Campaign {
                                Ok(flowy_tv::TvList::default())
                            } else {
                                list_client.list_query(
                                    workflow,
                                    Some(keyword.as_str()),
                                    &sort,
                                    page,
                                )
                            }
                        });
                        let skills = scope.spawn(move || {
                            skill_token
                                .as_ref()
                                .and_then(|_| skill_client.skills().ok())
                        });
                        (
                            carousel.join().unwrap_or_else(|_| {
                                Err("carousel join failed".into())
                            }),
                            campaigns.join().unwrap_or_else(|_| {
                                Err("campaign join failed".into())
                            }),
                            list.join().unwrap_or_else(|_| {
                                Err("tv list join failed".into())
                            }),
                            skills.join().ok().flatten(),
                            featured.join().ok().and_then(Result::ok),
                        )
                    });
                let carousel_ok = carousel.is_ok();
                let campaign_cards = carousel.unwrap_or_default().list;
                let plaza_cards = campaign_list.unwrap_or_default().list;
                let skills = skills.map_or_else(Vec::new, |page| {
                    page.list
                        .into_iter()
                        .map(|skill| {
                            if skill.display_name.trim().is_empty() {
                                skill.name
                            } else {
                                skill.display_name
                            }
                        })
                        .filter(|name| !name.trim().is_empty())
                        .collect::<Vec<_>>()
                });
                let (tv_cards, list_error) = match list {
                    Ok(list) => (
                        Some(
                            list.list
                                .into_iter()
                                .filter(|item| {
                                    !flowy_tv::is_canvas_workflow(
                                        &item.workflow,
                                    )
                                })
                                .map(tv_card)
                                .collect::<Vec<_>>(),
                        ),
                        None,
                    ),
                    Err(error) => (None, Some(error)),
                };
                Ok((
                    campaign_cards
                        .into_iter()
                        .map(campaign_card)
                        .collect::<Vec<_>>(),
                    plaza_cards
                        .into_iter()
                        .map(campaign_card)
                        .collect::<Vec<_>>(),
                    tv_cards,
                    skills,
                    list_error,
                    carousel_ok,
                    featured.map_or_else(Vec::new, |list| {
                        list.list
                            .into_iter()
                            .filter(|item| {
                                !flowy_tv::is_canvas_workflow(&item.workflow)
                            })
                            .map(tv_card)
                            .collect::<Vec<_>>()
                    }),
                ))
            },
            |_| Err("tv refresh failed".into()),
            move |this, result, cx| {
                if this.tv_epoch != epoch {
                    return;
                }
                this.tv_inflight = false;
                match result {
                    Ok((
                        campaigns,
                        campaign_list,
                        tv,
                        skills,
                        list_error,
                        carousel_ok,
                        featured,
                    )) => {
                        this.snapshot.tv_featured = featured;
                        this.snapshot.campaigns = campaigns;
                        this.snapshot.campaign_list = campaign_list;
                        this.carousel_loaded = carousel_ok;
                        if let Some(tv) = tv {
                            if this.snapshot.tv_page > 1 {
                                for card in tv {
                                    if !this
                                        .snapshot
                                        .tv
                                        .iter()
                                        .any(|item| item.id == card.id)
                                    {
                                        this.snapshot.tv.push(card);
                                    }
                                }
                            } else {
                                this.snapshot.tv = tv;
                            }
                            this.tv_loaded = true;
                            this.tv_retry_at = None;
                            if list_error.is_none()
                                && this.notice_is_plaza_failure()
                            {
                                this.notice.clear();
                            }
                        }
                        this.merge_skills(skills);
                        if let Some(error) = list_error {
                            this.tv_loaded = false;
                            this.tv_retry_at =
                                Some(Instant::now() + Duration::from_secs(8));
                            this.notice = this.classify_error(&error);
                        } else if this.snapshot.tv.is_empty()
                            && this.snapshot.campaigns.is_empty()
                            && apply_channel != TvChannel::Campaign
                            && apply_channel != TvChannel::Mine
                        {
                            this.tv_loaded = false;
                            this.carousel_loaded = false;
                            this.tv_retry_at =
                                Some(Instant::now() + Duration::from_secs(8));
                        } else if !carousel_ok {
                            this.tv_retry_at =
                                Some(Instant::now() + Duration::from_secs(8));
                        }
                        this.localize_tv_bg(epoch, cx);
                    }
                    Err(error) => {
                        this.tv_loaded = false;
                        this.carousel_loaded = false;
                        this.tv_retry_at =
                            Some(Instant::now() + Duration::from_secs(8));
                        this.notice = this.classify_error(&error);
                    }
                }
                this.push_view(cx);
            },
        );
    }

    fn notice_is_plaza_failure(&self) -> bool {
        let folded = self.notice.to_ascii_lowercase();
        folded.contains("transport")
            || folded.contains("timeout")
            || folded.contains("tv refresh")
            || self.notice == self.t("video.clip_failed")
    }

    fn merge_skills(&mut self, skills: Vec<String>) {
        for skill in skills {
            if !self.snapshot.skills.iter().any(|item| item == &skill) {
                self.snapshot.skills.push(skill);
            }
        }
    }

    fn create_skill(
        &mut self,
        desk: Entity<VideoDesk>,
        cx: &Context<'_, Self>,
    ) {
        let name = desk.read(cx).skill_name_text(cx);
        let body = desk.read(cx).skill_body_text(cx);
        if name.trim().is_empty() {
            self.notice = "请填写 Skill 名称".into();
            return;
        }
        match flowy_vimax::create_skill(
            &self.video_root,
            name.trim(),
            "",
            body.trim(),
        ) {
            Ok(skill) => {
                if !self.snapshot.skill_ids.iter().any(|item| item == &skill.id)
                {
                    self.snapshot.skill_ids.push(skill.id);
                }
                self.refresh_local_lists();
            }
            Err(error) => self.notice = error.to_string(),
        }
    }

    fn import_skill(cx: &Context<'_, Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: true,
            multiple: false,
            prompt: Some("导入 Skill".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |desk, cx| {
                match flowy_vimax::import_skill(&desk.video_root, &path) {
                    Ok(_) => desk.refresh_local_lists(),
                    Err(error) => desk.notice = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn publish_skill(&mut self, id: &str, cx: &mut Context<'_, Self>) {
        let _ = flowy_vimax::publish_skill_local(&self.video_root, id);
        if let Some(skill) = self
            .snapshot
            .skill_catalog
            .iter()
            .find(|skill| skill.id == id)
            .cloned()
            && let Some(token) = self.token()
        {
            let name = skill.name.clone();
            let display = skill.display_name.clone();
            let description = skill.description;
            let video_root = self.video_root.clone();
            let skill_id = skill.id;
            self.spawn_job(
                cx,
                "skill-publish",
                move || {
                    let playbook =
                        flowy_vimax::skill_playbook(&video_root, &skill_id)
                            .unwrap_or_default();
                    TvClient::new(Some(token)).skill_publish(
                        &video_root,
                        &skill_id,
                        &name,
                        &display,
                        &description,
                        &playbook,
                    )
                },
                |_| Err("skill publish failed".to_string()),
                |this, result, cx| {
                    if let Err(error) = result {
                        this.notice = this.classify_error(&error);
                    }
                    this.refresh_local_lists();
                    this.push_view(cx);
                },
            );
        } else {
            self.refresh_local_lists();
        }
    }

    fn install_hub_skill(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        let Some(token) = self.token() else {
            self.notice = self.t("video.login_required");
            return;
        };
        let video_root = self.video_root.clone();
        self.spawn_job(
            cx,
            "skill-install",
            move || {
                let client = TvClient::new(Some(token.clone()));
                let skill = client.skill_install(id)?;
                let name = if skill.display_name.trim().is_empty() {
                    skill.name.clone()
                } else {
                    skill.display_name.clone()
                };
                if let Some(url) = skill
                    .package_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    let scratch = video_root.join("skill-scratch");
                    flowy_core::fs::create_dir_all(&scratch)
                        .map_err(|error| error.to_string())?;
                    let pack = scratch.join(format!("hub-{id}.vimaxskill"));
                    client.download_preview(url, &pack)?;
                    flowy_vimax::import_skill(&video_root, &pack)
                        .map_err(|error| error.to_string())?;
                } else {
                    let playbook = skill
                        .playbook
                        .as_deref()
                        .filter(|value| !value.trim().is_empty())
                        .unwrap_or(skill.description.as_str());
                    flowy_vimax::create_skill(
                        &video_root,
                        &name,
                        &skill.description,
                        playbook,
                    )
                    .map_err(|error| error.to_string())?;
                }
                Ok::<(), String>(())
            },
            |_| Err("skill install failed".to_string()),
            |this, result, cx| {
                let installed = result.is_ok();
                if let Err(error) = result {
                    this.notice = this.classify_error(&error);
                }
                this.refresh_local_lists();
                if installed
                    && let Some(skill) = this.snapshot.skill_catalog.last()
                {
                    let skill_id = skill.id.clone();
                    if !this
                        .snapshot
                        .skill_ids
                        .iter()
                        .any(|item| item == &skill_id)
                    {
                        this.snapshot.skill_ids.push(skill_id);
                    }
                }
                this.push_view(cx);
            },
        );
    }

    fn like_hub_skill(
        &mut self,
        id: i64,
        liked: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(token) = self.token() {
            let _ = TvClient::new(Some(token)).skill_like(id, liked);
        }
        self.refresh_skill_hub(cx);
    }

    fn refresh_skill_hub(&mut self, cx: &mut Context<'_, Self>) {
        let Some(token) = self.token() else {
            return;
        };
        let keyword = self.view.as_ref().map_or_else(String::new, |view| {
            view.read(cx).skill_query_text(cx)
        });
        self.spawn_job(
            cx,
            "skill-hub",
            move || {
                let client = TvClient::new(Some(token));
                let hub = client
                    .skill_hub_list(Some(keyword.as_str()))
                    .unwrap_or_default();
                let mine = client.skill_hub_mine().unwrap_or_default();
                Ok::<_, String>((hub.list, mine.list))
            },
            |_| Err("skill hub failed".to_string()),
            |this, result, cx| {
                if let Ok((hub, mine)) = result {
                    this.snapshot.hub_skills =
                        hub.into_iter().map(hub_skill_card).collect();
                    this.snapshot.mine_skills =
                        mine.into_iter().map(hub_skill_card).collect();
                }
                this.push_view(cx);
            },
        );
    }

    fn localize_tv_bg(&mut self, epoch: u64, cx: &mut Context<'_, Self>) {
        let video_root = self.video_root.clone();
        let campaigns = self.snapshot.campaigns.clone();
        let campaign_list = self.snapshot.campaign_list.clone();
        let tv = self.snapshot.tv.clone();
        let featured = self.snapshot.tv_featured.clone();
        self.spawn_job(
            cx,
            "tv-covers",
            move || -> Result<_, String> {
                let campaigns = campaigns
                    .into_iter()
                    .map(|mut card| {
                        card.poster = localize_media(
                            &video_root,
                            &card.poster,
                            &format!("camp-{}.jpg", card.id),
                        );
                        card
                    })
                    .collect::<Vec<_>>();
                let campaign_list = campaign_list
                    .into_iter()
                    .map(|mut card| {
                        card.poster = localize_media(
                            &video_root,
                            &card.poster,
                            &format!("camp-list-{}.jpg", card.id),
                        );
                        card
                    })
                    .collect::<Vec<_>>();
                let tv = tv
                    .into_iter()
                    .map(|mut card| {
                        card.cover = localize_media(
                            &video_root,
                            &card.cover,
                            &format!("tv-{}.jpg", card.id),
                        );
                        card
                    })
                    .collect::<Vec<_>>();
                let featured = featured
                    .into_iter()
                    .map(|mut card| {
                        card.cover = localize_media(
                            &video_root,
                            &card.cover,
                            &format!("tv-featured-{}.jpg", card.id),
                        );
                        card
                    })
                    .collect::<Vec<_>>();
                Ok((campaigns, campaign_list, tv, featured))
            },
            |_| Err("tv covers failed".into()),
            move |this, result, cx| {
                if this.tv_epoch != epoch {
                    return;
                }
                if let Ok((campaigns, campaign_list, tv, featured)) = result {
                    this.snapshot.campaigns = campaigns;
                    this.snapshot.campaign_list = campaign_list;
                    this.snapshot.tv = tv;
                    this.snapshot.tv_featured = featured;
                }
                this.push_view(cx);
            },
        );
    }

    fn seed_default_models(&mut self) {
        if self.snapshot.video_model.trim().is_empty()
            && let Some(model) = pick_default_video(&self.snapshot.models_video)
        {
            self.snapshot.video_model = model;
        }
        if self.snapshot.image_model.trim().is_empty()
            && let Some(model) = self.snapshot.models_image.first()
        {
            self.snapshot.image_model.clone_from(model);
        }
        if self.snapshot.llm_model.trim().is_empty()
            && let Some(model) = pick_default_llm(&self.snapshot.models_llm)
        {
            self.snapshot.llm_model = model;
        }
    }

    fn load_models_bg(&mut self, cx: &mut Context<'_, Self>) {
        let Some(token) = self.token() else {
            return;
        };
        if self.models_inflight {
            return;
        }
        self.models_inflight = true;
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "video-models",
            move || {
                run_blocking(runtime, move || {
                    let client = flowy_auth::AuthClient::from_env();
                    let llm = model_ids(&client, &token, 1);
                    let video = model_ids(&client, &token, 4);
                    let image = model_ids(&client, &token, 6);
                    Ok((llm, image, video))
                })
            },
            |_| Err("model catalog failed".into()),
            |this, result, cx| {
                this.models_inflight = false;
                if let Ok((llm, image, video)) = result {
                    this.snapshot.models_llm = llm;
                    this.snapshot.models_image = filter_image_models(image);
                    this.snapshot.models_video = video;
                    this.seed_default_models();
                    this.save_draft();
                }
                this.push_view(cx);
            },
        );
    }

    fn open_recent(&mut self, id: &str, cx: &Context<'_, Self>) {
        if let Ok(task) = ClipStore::new(&self.video_root).get(id) {
            self.snapshot.place = VideoPlace::Clip;
            self.snapshot.clip = Some(clip_view(&task));
            if task.status == ClipStatus::Succeeded {
                self.open_player(&task.media_path, cx);
            } else if matches!(
                task.status,
                ClipStatus::Queued
                    | ClipStatus::Submitting
                    | ClipStatus::Running
            ) {
                self.start_job_poll(cx);
            }
            return;
        }
        self.open_session(id, cx);
    }

    fn open_session(&mut self, id: &str, cx: &Context<'_, Self>) {
        let service = self.vimax();
        let Ok(record) = service.get_session(id) else {
            self.notice = self.t("video.clip_failed");
            return;
        };
        let status = service.status(id).unwrap_or_default();
        let shots = service.storyboard(id).unwrap_or_default();
        let shots_first = shots.first().map_or(0, |shot| shot.idx);
        let selected_shot = self
            .snapshot
            .workspace
            .as_ref()
            .filter(|workspace| workspace.id == id)
            .map(|workspace| workspace.selected_shot)
            .filter(|idx| shots.iter().any(|shot| shot.idx == *idx))
            .unwrap_or(shots_first);
        let pending_video = status
            .pending_review
            .as_ref()
            .map(|pending| pending.video_path.clone());
        self.snapshot.place = VideoPlace::Workspace;
        self.snapshot.workspace = Some(WorkspaceView {
            id: record.session_id,
            title: record.title,
            workflow: record.workflow.as_str().into(),
            status: status.status.as_str().into(),
            stage: status.stage,
            message: status.message,
            credits: status.credits,
            film: PathBuf::from(&record.working_dir)
                .join(flowy_vimax::FINAL_VIDEO_FILENAME)
                .to_string_lossy()
                .into_owned(),
            cover: PathBuf::from(&record.working_dir)
                .join(flowy_vimax::COVER_FILENAME)
                .to_string_lossy()
                .into_owned(),
            shots: shots
                .into_iter()
                .map(|shot| ShotCard {
                    idx: shot.idx,
                    title: shot.title,
                    status: shot.status,
                    image: shot.image_path,
                    video: shot.video_path,
                    prompt: shot.prompt,
                    credits: shot.credits,
                    takes: shot
                        .takes
                        .iter()
                        .map(|take| take.id.clone())
                        .collect(),
                    current_take: shot.current_take,
                    refs: shot
                        .refs
                        .iter()
                        .map(|item| item.path.clone())
                        .collect(),
                    duration_secs: shot.duration_secs,
                })
                .collect(),
            selected_shot,
            messages: status
                .messages
                .into_iter()
                .map(|line| AgentLine {
                    role: line.role,
                    text: line.text,
                })
                .collect(),
            review_pending: status.pending_review.is_some(),
            planning: status.status == flowy_vimax::RunStatus::Planning,
            render_mode: record.render_mode,
            films: service
                .list_films(id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| row.0)
                .collect(),
            aspect: record.aspect_ratio.clone(),
            brief: if record.idea.trim().is_empty() {
                if record.script.trim().is_empty() {
                    record.novel_text
                } else {
                    record.script
                }
            } else {
                record.idea
            },
        });
        let current_media =
            self.player.as_ref().map(|player| player.snapshot().path);
        if let Some(path) = pending_video {
            if current_media.as_deref() != Some(Path::new(&path)) {
                self.open_player(&path, cx);
            }
        } else if let Some(workspace) = &self.snapshot.workspace
            && flowy_core::fs::is_file(&workspace.film)
            && current_media.as_deref() != Some(Path::new(&workspace.film))
        {
            self.open_player(&workspace.film.clone(), cx);
        }
        if status.status.is_active() {
            self.start_job_poll(cx);
        }
    }

    fn filled_snapshot(&self) -> VideoSnapshot {
        let mut snapshot = self.snapshot.clone();
        snapshot.notice = self.localized_notice();
        snapshot
    }

    fn open_player(&mut self, path: &str, cx: &Context<'_, Self>) {
        let scratch = self.video_root.join("player");
        let mut player = VideoPlayer::new(self.ffmpeg(), scratch);
        if player.open(Path::new(path)).is_ok() {
            let snap = player.play();
            self.apply_player_snapshot(&snap);
            self.player = Some(player);
            self.start_player_tick(cx);
        }
    }

    fn apply_player_snapshot(
        &mut self,
        snap: &flowy_video_player::PlayerSnapshot,
    ) {
        self.snapshot.player_playing = snap.playing;
        self.snapshot.player_silent = snap.silent_fallback;
        self.snapshot.player_position_ms = snap.position_ms;
        self.snapshot.player_duration_ms = snap.duration_ms;
        self.snapshot.player_volume = snap.volume;
        self.snapshot.player_muted = snap.muted;
        self.snapshot.player_frame = snap
            .frame
            .clone()
            .or_else(|| snap.poster.clone())
            .map_or_else(String::new, |path| {
                path.to_string_lossy().into_owned()
            });
    }

    fn toggle_player(&mut self, cx: &Context<'_, Self>) {
        if let Some(player) = &mut self.player {
            let snap = if player.snapshot().playing {
                player.pause()
            } else {
                player.play()
            };
            self.apply_player_snapshot(&snap);
            if snap.playing {
                self.start_player_tick(cx);
            }
        }
    }

    fn start_player_tick(&mut self, cx: &Context<'_, Self>) {
        if self.player_tick {
            return;
        }
        self.player_tick = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
                let job = this
                    .update(cx, |desk, cx| {
                        if let Some(player) = &mut desk.player {
                            let snap = player.advance(200);
                            let job = player.frame_job();
                            let playing = snap.playing;
                            desk.apply_player_snapshot(&snap);
                            cx.notify();
                            Some((job, playing))
                        } else {
                            None
                        }
                    })
                    .ok()
                    .flatten();
                let Some((frame_job, playing)) = job else {
                    break;
                };
                if let Some((ffmpeg, source, dest, position)) = frame_job {
                    let extracted = cx
                        .background_executor()
                        .spawn(async move {
                            flowy_video_player::extract_frame_at(
                                &ffmpeg, &source, &dest, position,
                            )
                            .ok()
                            .map(|()| dest)
                        })
                        .await;
                    if let Some(dest) = extracted {
                        let _ = this.update(cx, |desk, cx| {
                            desk.snapshot.player_frame =
                                dest.to_string_lossy().into_owned();
                            cx.notify();
                        });
                    }
                }
                if !playing {
                    break;
                }
            }
            let _ = this.update(cx, |desk, _| {
                desk.player_tick = false;
            });
        })
        .detach();
    }

    fn start_job_poll(&mut self, cx: &Context<'_, Self>) {
        if self.job_poll {
            return;
        }
        self.job_poll = true;
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                let keep = this
                    .update(cx, |desk, cx| {
                        let active = desk.poll_jobs(cx);
                        cx.notify();
                        active
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
            let _ = this.update(cx, |desk, _| {
                desk.job_poll = false;
            });
        })
        .detach();
    }

    fn poll_jobs(&mut self, cx: &Context<'_, Self>) -> bool {
        if let Some(clip) = &self.snapshot.clip
            && let Ok(task) = ClipStore::new(&self.video_root).get(&clip.id)
        {
            let running = matches!(
                task.status,
                ClipStatus::Queued
                    | ClipStatus::Submitting
                    | ClipStatus::Running
            );
            if task.status == ClipStatus::Succeeded
                && clip.status != "succeeded"
            {
                self.open_player(&task.media_path, cx);
            }
            self.snapshot.clip = Some(clip_view(&task));
            if running {
                return true;
            }
        }
        if let Some(workspace) = &self.snapshot.workspace {
            let id = workspace.id.clone();
            if let Ok(status) = self.vimax().status(&id)
                && status.status.is_active()
            {
                self.open_session(&id, cx);
                return true;
            }
            if let Ok(status) = self.vimax().status(&id)
                && workspace.status != status.status.as_str()
            {
                self.open_session(&id, cx);
            }
        }
        false
    }

    fn seek_player(&mut self, position_ms: u64) {
        if let Some(player) = &mut self.player {
            let snap = player.seek(position_ms);
            self.apply_player_snapshot(&snap);
        }
    }

    fn set_player_volume(&mut self, volume: f32) {
        if let Some(player) = &mut self.player {
            let snap = player.set_volume(volume);
            self.apply_player_snapshot(&snap);
        }
    }

    fn toggle_mute(&mut self) {
        if let Some(player) = &mut self.player {
            let muted = !player.snapshot().muted;
            let snap = player.set_muted(muted);
            self.apply_player_snapshot(&snap);
        }
    }

    fn cancel_current(&self) {
        self.job_cancel
            .store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(workspace) = &self.snapshot.workspace {
            let id = workspace.id.clone();
            let _ = self.vimax().cancel(&id);
        }
    }

    fn save_workspace_settings(&self) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        if let Ok(mut settings) = self.vimax().get_session(&workspace.id) {
            settings.style = look_prompt(&self.snapshot.look);
            settings.aspect_ratio = request_aspect(&self.snapshot.aspect);
            settings.llm_model.clone_from(&self.snapshot.llm_model);
            settings.image_model.clone_from(&self.snapshot.image_model);
            settings.video_model.clone_from(&self.snapshot.video_model);
            settings.resolution.clone_from(&self.snapshot.resolution);
            settings.fps = self.snapshot.fps;
            let _ = self.vimax().update_brief(
                &workspace.id,
                &workspace.brief,
                &settings,
            );
        }
    }

    fn review(&self, decision: ShotReviewDecision) {
        if let Some(workspace) = &self.snapshot.workspace {
            let _ = self.vimax().submit_review(&workspace.id, decision);
        }
    }

    fn patch_prompt(&mut self, prompt: &str) {
        let Some(workspace) = &self.snapshot.workspace else {
            return;
        };
        if workspace.planning {
            self.notice = self.t("video.planning_locked");
            return;
        }
        let id = workspace.id.clone();
        let _ = self.vimax().patch_shot(
            &id,
            workspace.selected_shot,
            ShotPacketPatch {
                prompt: Some(prompt.to_string()),
                visual_desc: None,
                duration_secs: None,
            },
        );
    }

    fn patch_shot_duration(&mut self, duration: u32) {
        let Some(workspace) = &self.snapshot.workspace else {
            return;
        };
        if workspace.planning {
            self.notice = self.t("video.planning_locked");
            return;
        }
        let id = workspace.id.clone();
        let _ = self.vimax().patch_shot(
            &id,
            workspace.selected_shot,
            ShotPacketPatch {
                prompt: None,
                visual_desc: None,
                duration_secs: Some(duration),
            },
        );
    }

    fn retake(&mut self, cx: &mut Context<'_, Self>) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        if workspace.planning {
            self.notice = self.t("video.planning_locked");
            return;
        }
        let token = self.token().unwrap_or_default();
        let service = self.vimax();
        let runtime = self.runtime.clone();
        self.job_cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let cancel = self.job_cancel.clone();
        self.start_job_poll(cx);
        self.spawn_job(
            cx,
            "vimax-retake",
            move || {
                run_blocking(runtime, move || {
                    let record = service
                        .get_session(&workspace.id)
                        .map_err(|e| e.to_string())?;
                    let backends = FlowyBackends::new(
                        token,
                        record.session_id.clone(),
                        record.llm_model,
                        record.image_model,
                        record.video_model,
                        record.aspect_ratio,
                        record.resolution,
                    )
                    .with_cancel(cancel);
                    let pipeline = PipelineBackends {
                        chat: &backends,
                        image: &backends,
                        video: &backends,
                    };
                    service
                        .retake(
                            &workspace.id,
                            workspace.selected_shot,
                            &pipeline,
                        )
                        .map(|_| workspace.id)
                        .map_err(|error| error.to_string())
                })
            },
            |_| Err("retake worker failed".into()),
            |this, result, cx| {
                if let Ok(id) = result {
                    this.open_session(&id, cx);
                }
                cx.notify();
            },
        );
    }

    fn publish(
        &mut self,
        cx: &mut Context<'_, Self>,
        campaign_id: Option<i64>,
    ) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        self.publish_session(&workspace.id, cx, campaign_id);
    }

    fn publish_session(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
        campaign_id: Option<i64>,
    ) {
        if self.token().is_none() {
            self.notice = self.t("video.login_required");
            return;
        }
        if let Some(workspace) = &self.snapshot.workspace
            && (workspace.status != "succeeded"
                || !flowy_core::fs::is_file(&workspace.film)
                || !flowy_core::fs::is_file(&workspace.cover))
        {
            self.notice = self.t("video.clip_failed");
            return;
        }
        let title = self
            .vimax()
            .get_session(session_id)
            .map_or_else(|_| String::new(), |record| record.title);
        let token = self.token();
        let video_root = self.video_root.clone();
        let session_id = session_id.to_string();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-publish",
            move || {
                run_blocking(runtime, move || {
                    TvClient::new(token).publish(
                        &video_root,
                        &session_id,
                        &title,
                        campaign_id,
                    )
                })
            },
            |_| Err("publish worker failed".into()),
            |this, result, cx| {
                this.notice = match result {
                    Ok(status) => status,
                    Err(error) => this.classify_error(&error),
                };
                this.push_view(cx);
            },
        );
    }

    fn like(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        if self.token().is_none() {
            self.notice = self.t("video.login_required");
            return;
        }
        let liked = self
            .snapshot
            .tv
            .iter()
            .chain(self.snapshot.tv_detail.iter())
            .chain(self.snapshot.campaign_entries.iter())
            .chain(self.snapshot.campaign_winners.iter())
            .find(|card| card.id == id)
            .is_some_and(|card| card.liked);
        let token = self.token();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-like",
            move || {
                run_blocking(runtime, move || {
                    TvClient::new(token).like(id, !liked)
                })
            },
            |_| Err("like failed".into()),
            move |this, result, cx| {
                match result {
                    Ok(()) => {
                        if let Some(card) = &mut this.snapshot.tv_detail
                            && card.id == id
                        {
                            card.liked = !liked;
                            card.likes = if card.liked {
                                card.likes.saturating_add(1)
                            } else {
                                card.likes.saturating_sub(1)
                            };
                        }
                    }
                    Err(error) => this.notice = this.classify_error(&error),
                }
                this.refresh_tv_bg(cx);
                this.push_view(cx);
            },
        );
    }

    fn remix(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        if self.token().is_none() {
            self.notice = self.t("video.login_required");
            return;
        }
        let token = self.token();
        let video_root = self.video_root.clone();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-remix",
            move || {
                run_blocking(runtime, move || {
                    TvClient::new(token).remix(
                        id,
                        &video_root,
                        &video_root.join("tv-scratch"),
                    )
                })
            },
            |_| Err("remix failed".into()),
            |this, result, cx| {
                match result {
                    Ok(session) => this.open_session(&session, cx),
                    Err(error) => this.notice = this.classify_error(&error),
                }
                this.push_view(cx);
            },
        );
    }

    fn open_tv(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        let token = self.token();
        let video_root = self.video_root.clone();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-open",
            move || {
                run_blocking(runtime, move || {
                    let client = TvClient::new(token);
                    let detail = client.detail(id)?;
                    if flowy_tv::is_canvas_workflow(&detail.workflow) {
                        return Err("canvas packages are not supported".into());
                    }
                    let mut preview = None;
                    if let Some(url) = detail.preview_url.clone() {
                        let dest = video_root
                            .join("tv-scratch")
                            .join(format!("tv-{id}.mp4"));
                        if client.download_preview(&url, &dest).is_ok() {
                            preview = Some(dest);
                        }
                    }
                    Ok((detail, preview))
                })
            },
            |_| Err("tv detail failed".into()),
            |this, result, cx| {
                match result {
                    Ok((detail, preview)) => {
                        this.snapshot.tv_detail = Some(tv_card(detail));
                        if let Some(path) = preview {
                            this.open_player(&path.to_string_lossy(), cx);
                        }
                    }
                    Err(error) => this.notice = this.classify_error(&error),
                }
                this.push_view(cx);
            },
        );
    }

    fn step_tv(&mut self, delta: i32, cx: &mut Context<'_, Self>) {
        let Some(current) =
            self.snapshot.tv_detail.as_ref().map(|card| card.id)
        else {
            return;
        };
        let ids: Vec<i64> =
            self.snapshot.tv.iter().map(|card| card.id).collect();
        let Some(index) = ids.iter().position(|id| *id == current) else {
            return;
        };
        let next = if delta < 0 {
            index.saturating_sub(1)
        } else {
            (index + 1).min(ids.len().saturating_sub(1))
        };
        if let Some(id) = ids.get(next).copied() {
            self.open_tv(id, cx);
        }
    }

    fn open_campaign(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        let token = self.token();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-campaign",
            move || {
                run_blocking(runtime, move || {
                    let client = TvClient::new(token);
                    let detail = client.campaign(id)?;
                    let winners =
                        client.campaign_winners(id).unwrap_or_default();
                    let entries =
                        client.campaign_submissions(id).unwrap_or_default();
                    Ok((detail, winners, entries))
                })
            },
            |_| Err("campaign failed".into()),
            |this, result, cx| {
                if let Ok((detail, winners, entries)) = result {
                    this.snapshot.place = VideoPlace::Campaign;
                    this.snapshot.campaign_id = detail.id;
                    this.snapshot.campaign_title = detail.title;
                    this.snapshot.campaign_end = detail.end_at;
                    this.snapshot.campaign_phase =
                        detail.phase.unwrap_or_default();
                    this.snapshot.campaign_summary =
                        detail.summary.unwrap_or_default();
                    this.snapshot.campaign_can_submit =
                        detail.can_submit.unwrap_or(true);
                    this.snapshot.campaign_cover =
                        detail.cover_url.unwrap_or_default();
                    this.snapshot.campaign_html =
                        flowy_tv::sanitize_campaign_html(
                            detail.content.as_deref().unwrap_or(""),
                        );
                    this.snapshot.campaign_winners = winners
                        .list
                        .into_iter()
                        .filter(|item| {
                            !flowy_tv::is_canvas_workflow(&item.workflow)
                        })
                        .map(tv_card)
                        .collect();
                    this.snapshot.campaign_entries = entries
                        .list
                        .into_iter()
                        .filter(|item| {
                            !flowy_tv::is_canvas_workflow(&item.workflow)
                        })
                        .map(tv_card)
                        .collect();
                    this.refresh_local_lists();
                }
                this.push_view(cx);
            },
        );
    }

    fn delete_session(&mut self, id: &str) {
        if self.snapshot.workspace.is_some() && !self.snapshot.confirm_delete {
            self.snapshot.confirm_delete = true;
            self.notice = self.t("video.confirm_delete");
            return;
        }
        self.snapshot.confirm_delete = false;
        let _ = self.vimax().delete_session(id);
        self.snapshot.place = VideoPlace::Home;
        self.snapshot.workspace = None;
        self.refresh_local_lists();
    }

    fn regenerate_clip(&mut self, cx: &mut Context<'_, Self>) {
        if let Some(clip) = self.snapshot.clip.clone() {
            self.snapshot.references.clone_from(&clip.references);
            self.snapshot.duration = clip.duration;
            self.snapshot.aspect.clone_from(&clip.aspect);
            self.snapshot.resolution.clone_from(&clip.resolution);
            if !clip.model.is_empty() {
                self.snapshot.video_model.clone_from(&clip.model);
            }
            self.start_clip(clip.prompt, cx);
        }
    }

    fn cancel_clip(&mut self) {
        if let Some(clip) = &self.snapshot.clip {
            let token = self.token().unwrap_or_default();
            let _ = ClipWorker::new(ClipStore::new(&self.video_root), token)
                .cancel(&clip.id);
            if let Ok(task) = ClipStore::new(&self.video_root).get(&clip.id) {
                self.snapshot.clip = Some(clip_view(&task));
            }
        }
    }

    fn retake_following(&mut self, cx: &mut Context<'_, Self>) {
        let Some(workspace) = self.snapshot.workspace.clone() else {
            return;
        };
        if workspace.planning {
            self.notice = self.t("video.planning_locked");
            return;
        }
        let token = self.token().unwrap_or_default();
        let service = self.vimax();
        let runtime = self.runtime.clone();
        self.job_cancel
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let cancel = self.job_cancel.clone();
        self.start_job_poll(cx);
        self.spawn_job(
            cx,
            "vimax-retake-follow",
            move || {
                run_blocking(runtime, move || {
                    let record = service
                        .get_session(&workspace.id)
                        .map_err(|error| error.to_string())?;
                    let backends = FlowyBackends::new(
                        token,
                        record.session_id.clone(),
                        record.llm_model,
                        record.image_model,
                        record.video_model,
                        record.aspect_ratio,
                        record.resolution,
                    )
                    .with_cancel(cancel);
                    let pipeline = PipelineBackends {
                        chat: &backends,
                        image: &backends,
                        video: &backends,
                    };
                    service
                        .retake_following(
                            &workspace.id,
                            workspace.selected_shot,
                            &pipeline,
                        )
                        .map(|_| workspace.id)
                        .map_err(|error| error.to_string())
                })
            },
            |_| Err("retake following failed".into()),
            |this, result, cx| {
                match result {
                    Ok(id) => this.open_session(&id, cx),
                    Err(error) => this.notice = this.classify_error(&error),
                }
                cx.notify();
            },
        );
    }

    fn insert_mention(
        &mut self,
        desk: Entity<VideoDesk>,
        index: u32,
        shot: bool,
        cx: &Context<'_, Self>,
    ) {
        let token = format!("@图片{} ", index.saturating_add(1));
        if shot {
            if self
                .snapshot
                .workspace
                .as_ref()
                .is_some_and(|workspace| workspace.planning)
            {
                self.notice = self.t("video.planning_locked");
                return;
            }
            let prompt =
                replace_mention_query(&desk.read(cx).prompt_text(cx), &token);
            self.patch_prompt(&prompt);
            let selected = self
                .snapshot
                .workspace
                .as_ref()
                .map(|workspace| workspace.selected_shot);
            if let Some(selected) = selected
                && let Some(workspace) = &mut self.snapshot.workspace
                && let Some(card) =
                    workspace.shots.iter_mut().find(|item| item.idx == selected)
            {
                card.prompt = prompt;
            }
            self.snapshot.prompt_epoch =
                self.snapshot.prompt_epoch.saturating_add(1);
            return;
        }
        let draft =
            replace_mention_query(&desk.read(cx).draft_text(cx), &token);
        self.snapshot.draft = draft;
        self.snapshot.mention_open = false;
        self.snapshot.draft_epoch = self.snapshot.draft_epoch.saturating_add(1);
        self.save_draft();
    }

    fn open_url(url: &str) {
        let trimmed = url.trim();
        if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
            let _ = open::that(trimmed);
        }
    }

    fn open_clip_folder(&self) {
        if let Some(clip) = &self.snapshot.clip
            && !clip.media.is_empty()
        {
            let path = Path::new(&clip.media);
            let target = path.parent().unwrap_or(path);
            let _ = open::that(target);
            return;
        }
        if let Some(workspace) = &self.snapshot.workspace {
            let path = Path::new(&workspace.film);
            let target = path.parent().unwrap_or(path);
            let _ = open::that(target);
        }
    }

    fn export_current(&self, cx: &Context<'_, Self>) {
        if let Some(workspace) = self.snapshot.workspace.clone() {
            if workspace.planning
                || workspace.status == "planning"
                || workspace.status == "rendering"
            {
                return;
            }
            let suggested = format!("{}.nomivimax", workspace.id);
            let dir = self.video_root.join("exports");
            let _ = flowy_core::fs::create_dir_all(&dir);
            let selected = cx.prompt_for_new_path(&dir, Some(&suggested));
            let video_root = self.video_root.clone();
            let session_id = workspace.id;
            cx.spawn(async move |this, cx| {
                let Ok(Ok(Some(dest))) = selected.await else {
                    return;
                };
                let store = flowy_vimax::SessionStore::new(&video_root);
                let result =
                    flowy_vimax::export_session(&store, &session_id, &dest);
                let _ = this.update(cx, |desk, cx| {
                    if let Err(error) = result {
                        desk.notice = error.to_string();
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        self.open_clip_folder();
    }

    fn rename(&mut self, title: &str) {
        let Some(id) = self
            .snapshot
            .workspace
            .as_ref()
            .map(|workspace| workspace.id.clone())
        else {
            return;
        };
        let _ = self.vimax().rename(&id, title);
        if let Some(workspace) = &mut self.snapshot.workspace {
            workspace.title = title.chars().take(80).collect();
        }
    }

    fn import_archive(&self, cx: &Context<'_, Self>) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.t("video.import").into()),
        });
        let video_root = self.video_root.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let _ = this.update(cx, |desk, cx| {
                if flowy_vimax::refuse_if_canvas(&path).is_err() {
                    desk.notice = desk.t("video.canvas_unsupported");
                    cx.notify();
                    return;
                }
                let store = flowy_vimax::SessionStore::new(&video_root);
                match flowy_vimax::import_archive(&store, &path) {
                    Ok(record) => desk.open_session(&record.session_id, cx),
                    Err(error) => desk.notice = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_reference(&self, cx: &Context<'_, Self>, bind_shot: bool) {
        let picked = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.t("video.import").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let _ = this.update(cx, |desk, cx| {
                let stored: Vec<String> = paths
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect();
                if bind_shot {
                    if desk
                        .snapshot
                        .workspace
                        .as_ref()
                        .is_some_and(|workspace| workspace.planning)
                    {
                        desk.notice = desk.t("video.planning_locked");
                        cx.notify();
                        return;
                    }
                    if let Some(workspace) = &desk.snapshot.workspace {
                        for path in &stored {
                            let _ = desk.vimax().add_shot_ref(
                                &workspace.id,
                                workspace.selected_shot,
                                path,
                            );
                        }
                        let id = workspace.id.clone();
                        desk.open_session(&id, cx);
                    }
                } else {
                    for path in stored {
                        if desk.snapshot.references.len() >= 8 {
                            desk.notice = desk.t("video.refs_capped");
                            break;
                        }
                        if !usable_upload(&path) {
                            desk.notice = desk.t("video.refs_invalid");
                            continue;
                        }
                        if is_document(&path) {
                            if flowy_core::fs::metadata(&path)
                                .is_ok_and(|meta| meta.len() > 5 * 1024 * 1024)
                            {
                                desk.notice = desk.t("video.refs_invalid");
                                continue;
                            }
                            if let Ok(text) =
                                flowy_core::fs::read_to_string(&path)
                            {
                                desk.snapshot.draft = text;
                                desk.snapshot.document_name = Path::new(&path)
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or("document")
                                    .to_string();
                                desk.snapshot.draft_epoch =
                                    desk.snapshot.draft_epoch.saturating_add(1);
                                if desk.snapshot.workflow == DramaWorkflow::Idea
                                {
                                    desk.snapshot.workflow =
                                        DramaWorkflow::Script;
                                }
                            }
                            continue;
                        }
                        if !desk
                            .snapshot
                            .references
                            .iter()
                            .any(|item| item == &path)
                        {
                            desk.snapshot.references.push(path);
                        }
                    }
                    desk.save_draft();
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn unbind_shot_ref(&self, path: &str) {
        let Some(workspace) = &self.snapshot.workspace else {
            return;
        };
        let id = workspace.id.clone();
        let _ =
            self.vimax()
                .remove_shot_ref(&id, workspace.selected_shot, path);
    }

    fn labels(&self) -> VideoLabels {
        VideoLabels {
            title: self.t("video.title").into(),
            mode_clip: self.t("video.mode.clip").into(),
            mode_drama: self.t("video.mode.drama").into(),
            send_storyboard: self.t("video.send.storyboard").into(),
            send_clip: self.t("video.send.clip").into(),
            tab_tv: self.t("video.tab.tv").into(),
            tab_recent: self.t("video.tab.recent").into(),
            workflow_idea: self.t("video.workflow.idea").into(),
            workflow_script: self.t("video.workflow.script").into(),
            workflow_novel: self.t("video.workflow.novel").into(),
            placeholder_idea: self.t("video.placeholder.idea").into(),
            placeholder_script: self.t("video.placeholder.script").into(),
            placeholder_novel: self.t("video.placeholder.novel").into(),
            placeholder_clip: self.t("video.placeholder.clip").into(),
            recent_empty: self.t("video.recent.empty").into(),
            import: self.t("video.import").into(),
            plan: self.t("video.plan").into(),
            render: self.t("video.render").into(),
            continue_run: self.t("video.continue").into(),
            cancel: self.t("video.cancel").into(),
            approve: self.t("video.approve").into(),
            continuous: self.t("video.continuous").into(),
            pause: self.t("video.pause").into(),
            publish: self.t("video.publish").into(),
            remix: self.t("video.remix").into(),
            like: self.t("video.like").into(),
            back: self.t("video.back").into(),
            regenerate: self.t("video.regenerate").into(),
            open_folder: self.t("video.open_folder").into(),
            ffmpeg_missing: self.t("video.ffmpeg_missing").into(),
            login_required: self.t("video.login_required").into(),
            credits: self.t("video.credits").into(),
            canvas_unsupported: self.t("video.canvas_unsupported").into(),
            play: self.t("video.play").into(),
            pause_play: self.t("video.pause_play").into(),
            channel_all: self.t("video.channel.all").into(),
            channel_mine: self.t("video.channel.mine").into(),
            channel_campaign: self.t("video.channel.campaign").into(),
            channel_idea: self.t("video.channel.idea").into(),
            channel_script: self.t("video.workflow.script").into(),
            channel_novel: self.t("video.workflow.novel").into(),
            refresh: self.t("video.refresh").into(),
            mute: self.t("video.mute").into(),
            volume: self.t("video.volume").into(),
            seek: self.t("video.seek").into(),
            fullscreen: self.t("video.fullscreen").into(),
            resolution: self.t("video.resolution").into(),
            delete: self.t("video.delete").into(),
            rail: self.t("video.rail").into(),
            export: self.t("video.export").into(),
            look: self.t("video.look").into(),
            aspect: self.t("video.aspect").into(),
            duration: self.t("video.duration").into(),
            silent: self.t("video.silent").into(),
            model_llm: self.t("video.models.llm").into(),
            model_image: self.t("video.models.image").into(),
            model_video: self.t("video.models.video").into(),
            auto: self.t("video.auto").into(),
            skill: self.t("video.skill").into(),
            prefs: self.t("video.prefs").into(),
            retake: self.t("video.shot.retake").into(),
            bind_ref: self.t("video.shot.bind").into(),
            unbind_ref: self.t("video.shot.unbind").into(),
            render_review: self.t("video.render.review").into(),
            render_continuous: self.t("video.render.continuous").into(),
            campaign_submit: self.t("video.campaign.submit").into(),
            campaign_countdown: self.t("video.campaign.countdown").into(),
            campaign_winners: self.t("video.campaign.winners").into(),
            campaign_entries: self.t("video.campaign.entries").into(),
            tv_prev: self.t("video.tv.prev").into(),
            tv_next: self.t("video.tv.next").into(),
            clip_queued: self.t("video.clip.queued").into(),
            clip_running: self.t("video.clip.running").into(),
            clip_failed: self.t("video.clip.failed").into(),
            clip_succeeded: self.t("video.clip.succeeded").into(),
            rename: self.t("video.rename").into(),
            save_prompt: self.t("video.shot.save").into(),
            retake_following: self.t("video.shot.retake_following").into(),
            mention: self.t("video.mention").into(),
            planning_locked: self.t("video.planning_locked").into(),
            hero_drama: self.t("video.hero.drama").into(),
            hero_clip: self.t("video.hero.clip").into(),
            hint_drama: self.t("video.hint.drama").into(),
            hint_clip: self.t("video.hint.clip").into(),
            look_cinematic: self.t("video.look.cinematic").into(),
            look_anime: self.t("video.look.anime").into(),
            tv_empty: self.t("video.tv.empty").into(),
            liked: self.t("video.liked").into(),
            search: self.t("video.search").into(),
            load_more: self.t("video.load_more").into(),
            sort_latest: self.t("video.sort.latest").into(),
            sort_hot: self.t("video.sort.hot").into(),
            campaign_live: self.t("video.campaign.live").into(),
            campaign_ended: self.t("video.campaign.ended").into(),
            copy: self.t("video.copy").into(),
            films: self.t("video.films").into(),
            remove: self.t("video.remove").into(),
            aspect_pick: self.t("video.aspect.pick").into(),
            model_quality: self.t("video.models.quality").into(),
            skill_search: self.t("video.skill.search").into(),
            look_search: self.t("video.look.search").into(),
            confirm_delete: self.t("video.confirm_delete").into(),
            mine_login: self.t("video.mine.login").into(),
            fps: self.t("video.fps").into(),
            brief: self.t("video.brief").into(),
            save_brief: self.t("video.save_brief").into(),
            model_missing: self.t("video.model_missing").into(),
            featured: self.t("video.featured").into(),
            document: self.t("video.document").into(),
            skill_tab_all: self.t("video.skill.tab.all").into(),
            skill_tab_hub: self.t("video.skill.tab.hub").into(),
            skill_tab_mine: self.t("video.skill.tab.mine").into(),
            skill_default: self.t("video.skill.default").into(),
            skill_selected: self.t("video.skill.selected").into(),
            skill_login: self.t("video.skill.login").into(),
            skill_hub_empty: self.t("video.skill.hub_empty").into(),
            skill_install: self.t("video.skill.install").into(),
            skill_like: self.t("video.skill.like").into(),
            skill_unlike: self.t("video.skill.unlike").into(),
            skill_unpublish: self.t("video.skill.unpublish").into(),
            skill_create: self.t("video.skill.create").into(),
            skill_import: self.t("video.skill.import").into(),
            skill_mine_empty: self.t("video.skill.mine_empty").into(),
            skill_empty: self.t("video.skill.empty").into(),
            look_all: self.t("video.look.all").into(),
            look_live: self.t("video.look.live").into(),
            look_genre: self.t("video.look.genre").into(),
            look_anim: self.t("video.look.anim").into(),
            look_illust: self.t("video.look.illust").into(),
            look_craft: self.t("video.look.craft").into(),
            look_none: self.t("video.look.none").into(),
            look_custom: self.t("video.look.custom").into(),
            status_planning: self.t("video.status.planning").into(),
            status_rendering: self.t("video.status.rendering").into(),
            status_review: self.t("video.status.review").into(),
            status_succeeded: self.t("video.status.succeeded").into(),
            status_failed: self.t("video.status.failed").into(),
            status_interrupted: self.t("video.status.interrupted").into(),
            status_cancelled: self.t("video.status.cancelled").into(),
            status_queued: self.t("video.status.queued").into(),
            status_running: self.t("video.status.running").into(),
            status_idle: self.t("video.status.idle").into(),
            stage_storyboard: self.t("video.stage.storyboard").into(),
            stage_rendering: self.t("video.stage.rendering").into(),
            stage_film: self.t("video.stage.film").into(),
            stage_review: self.t("video.stage.review").into(),
            stage_idea: self.t("video.stage.idea").into(),
            recent_search: self.t("video.recent.search").into(),
            credits_estimate: self.t("video.credits.estimate").into(),
            skill_publish: self.t("video.skill.publish").into(),
            model_unset: self.t("video.models.unset").into(),
        }
    }

    fn relocalize_notice(&mut self) {
        self.notice = self.localized_notice();
    }

    fn localized_notice(&self) -> String {
        if self.notice.starts_with("video.") {
            self.t(&self.notice)
        } else {
            self.notice.clone()
        }
    }

    fn load_draft(&mut self) {
        let path = self.video_root.join("draft.json");
        let Ok(text) = flowy_core::fs::read_to_string(&path) else {
            return;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
            return;
        };
        if let Some(draft) = value.get("draft").and_then(|item| item.as_str()) {
            self.snapshot.draft = draft.to_string();
        }
        if let Some(look) = value.get("look").and_then(|item| item.as_str()) {
            self.snapshot.look = look_prompt(look);
        }
        if let Some(aspect) = value.get("aspect").and_then(|item| item.as_str())
        {
            self.snapshot.aspect = aspect.to_string();
        }
        if let Some(resolution) =
            value.get("resolution").and_then(|item| item.as_str())
        {
            self.snapshot.resolution = resolution.to_string();
        }
        if let Some(duration) =
            value.get("duration").and_then(serde_json::Value::as_u64)
        {
            self.snapshot.duration = u32::try_from(duration).unwrap_or(8);
        }
        if let Some(fps) = value.get("fps").and_then(serde_json::Value::as_u64)
        {
            self.snapshot.fps = u32::try_from(fps).unwrap_or(24);
        }
        if let Some(mode) = value.get("mode").and_then(|item| item.as_str()) {
            self.snapshot.mode = if mode.eq_ignore_ascii_case("clip") {
                VideoMode::Clip
            } else {
                VideoMode::Drama
            };
        }
        if let Some(workflow) =
            value.get("workflow").and_then(|item| item.as_str())
        {
            self.snapshot.workflow = match workflow {
                "script" => DramaWorkflow::Script,
                "novel" => DramaWorkflow::Novel,
                _ => DramaWorkflow::Idea,
            };
        }
        if let Some(model) =
            value.get("llm_model").and_then(|item| item.as_str())
        {
            self.snapshot.llm_model = model.to_string();
        }
        if let Some(model) =
            value.get("image_model").and_then(|item| item.as_str())
        {
            self.snapshot.image_model = model.to_string();
        }
        if let Some(model) =
            value.get("video_model").and_then(|item| item.as_str())
        {
            self.snapshot.video_model = model.to_string();
        }
        if let Some(skill) = value.get("skill").and_then(|item| item.as_str()) {
            self.snapshot.skill = skill.to_string();
        }
        if let Some(ids) =
            value.get("skill_ids").and_then(|item| item.as_array())
        {
            self.snapshot.skill_ids = ids
                .iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .collect();
        } else if !self.snapshot.skill.trim().is_empty() {
            self.snapshot.skill_ids = vec![self.snapshot.skill.clone()];
        }
        if let Some(auto) =
            value.get("auto_plan").and_then(serde_json::Value::as_bool)
        {
            self.snapshot.auto_plan = auto;
        }
        if let Some(kind) =
            value.get("media_kind").and_then(|item| item.as_str())
        {
            self.snapshot.media_kind = kind.to_string();
        }
        if let Some(mode) =
            value.get("render_mode").and_then(|item| item.as_str())
        {
            self.snapshot.render_mode = mode.to_string();
        }
        if let Some(refs) =
            value.get("references").and_then(|item| item.as_array())
        {
            self.snapshot.references = refs
                .iter()
                .filter_map(|item| item.as_str().map(ToOwned::to_owned))
                .take(8)
                .collect();
        }
        self.snapshot.draft_epoch = self.snapshot.draft_epoch.saturating_add(1);
    }

    fn save_draft(&self) {
        let body = serde_json::json!({
            "draft": self.snapshot.draft,
            "look": self.snapshot.look,
            "aspect": self.snapshot.aspect,
            "resolution": self.snapshot.resolution,
            "duration": self.snapshot.duration,
            "mode": format!("{:?}", self.snapshot.mode),
            "workflow": match self.snapshot.workflow {
                DramaWorkflow::Script => "script",
                DramaWorkflow::Novel => "novel",
                DramaWorkflow::Idea => "idea",
            },
            "llm_model": self.snapshot.llm_model,
            "image_model": self.snapshot.image_model,
            "video_model": self.snapshot.video_model,
            "skill": self.snapshot.skill,
            "skill_ids": self.snapshot.skill_ids,
            "auto_plan": self.snapshot.auto_plan,
            "media_kind": self.snapshot.media_kind,
            "render_mode": self.snapshot.render_mode,
            "references": self.snapshot.references,
            "fps": self.snapshot.fps,
        });
        if let Ok(bytes) = serde_json::to_vec_pretty(&body) {
            let _ = flowy_core::persistence::atomic_write(
                &self.video_root.join("draft.json"),
                &bytes,
            );
        }
    }

    fn resume_clips(&mut self, cx: &mut Context<'_, Self>) {
        let Ok(tasks) = ClipStore::new(&self.video_root).list() else {
            return;
        };
        let Some(token) = self.token() else {
            return;
        };
        for task in tasks {
            if task.status == ClipStatus::Running && task.remote_id.is_some() {
                let video_root = self.video_root.clone();
                let task_id = task.id;
                let token = token.clone();
                let runtime = self.runtime.clone();
                self.start_job_poll(cx);
                self.spawn_job(
                    cx,
                    "clip-resume",
                    move || {
                        run_blocking(runtime, move || {
                            ClipWorker::new(ClipStore::new(video_root), token)
                                .run(&task_id)
                        })
                    },
                    |_| Err("clip resume failed".into()),
                    |this, result, cx| {
                        if let Ok(task) = result
                            && this.snapshot.place == VideoPlace::Clip
                            && this
                                .snapshot
                                .clip
                                .as_ref()
                                .is_some_and(|clip| clip.id == task.id)
                        {
                            this.snapshot.clip = Some(clip_view(&task));
                            if task.status == ClipStatus::Succeeded {
                                this.open_player(&task.media_path, cx);
                            }
                        }
                        this.refresh_local_lists();
                        cx.notify();
                    },
                );
            }
        }
    }

    fn refresh_current(&mut self) {
        if let Some(workspace) = &self.snapshot.workspace {
            let id = workspace.id.clone();
            // open_session needs cx for player; refresh_current is called from
            // on_action which has cx. Keep a lightweight status reload here.
            if let Ok(status) = self.vimax().status(&id)
                && let Some(workspace) = &mut self.snapshot.workspace
            {
                workspace.status = status.status.as_str().into();
                workspace.stage = status.stage;
                workspace.message = status.message;
                workspace.review_pending = status.pending_review.is_some();
                workspace.planning =
                    status.status == flowy_vimax::RunStatus::Planning;
            }
        } else if let Some(clip) = &self.snapshot.clip
            && let Ok(task) = ClipStore::new(&self.video_root).get(&clip.id)
        {
            self.snapshot.clip = Some(clip_view(&task));
        }
        self.refresh_local_lists();
    }

    fn step_shot(&mut self, delta: i32) {
        let Some(workspace) = &mut self.snapshot.workspace else {
            return;
        };
        if workspace.shots.is_empty() {
            return;
        }
        let current = workspace
            .shots
            .iter()
            .position(|shot| shot.idx == workspace.selected_shot)
            .unwrap_or(0);
        let len = workspace.shots.len();
        let next = if delta < 0 {
            current.saturating_sub(1)
        } else {
            (current + 1).min(len - 1)
        };
        workspace.selected_shot = workspace.shots[next].idx;
    }

    fn select_take(&self, take: &str) {
        let Some(workspace) = &self.snapshot.workspace else {
            return;
        };
        let _ = self.vimax().select_take(
            &workspace.id,
            workspace.selected_shot,
            take,
        );
    }

    fn delete_tv(&mut self, id: i64, cx: &mut Context<'_, Self>) {
        if self.token().is_none() {
            self.notice = self.t("video.login_required");
            return;
        }
        let token = self.token();
        let runtime = self.runtime.clone();
        self.spawn_job(
            cx,
            "tv-delete",
            move || {
                run_blocking(runtime, move || TvClient::new(token).delete(id))
            },
            |_| Err("delete failed".into()),
            |this, result, cx| {
                if let Err(error) = result {
                    this.notice = this.classify_error(&error);
                }
                this.snapshot.tv_detail = None;
                this.refresh_tv_bg(cx);
                this.push_view(cx);
            },
        );
    }

    fn delete_clip(&mut self, id: &str) {
        let _ = ClipStore::new(&self.video_root).delete(id);
        self.refresh_local_lists();
    }

    fn classify_error(&self, error: &str) -> String {
        let folded = error.to_ascii_lowercase();
        if folded.contains("credit")
            || error.contains("积分")
            || folded.contains("quota")
            || folded.contains("insufficient")
        {
            self.t("video.credits_insufficient")
        } else if folded.contains("not signed")
            || folded.contains("unauthor")
            || folded.contains("login")
            || folded.contains("notauthenticated")
            || folded == "auth"
            || folded.contains("\"auth\"")
        {
            self.t("video.login_required")
        } else if folded.contains("ffmpeg") {
            self.t("video.ffmpeg_missing")
        } else if folded.contains("review")
            || folded.contains("sensitive")
            || folded.contains("rejected")
        {
            self.t("video.review_failed")
        } else if error.trim().is_empty() {
            self.t("video.clip_failed")
        } else {
            error.to_string()
        }
    }

    fn t(&self, key: &str) -> String {
        self.i18n
            .as_ref()
            .map_or_else(|| key.to_string(), |i18n| i18n.t(key))
    }
}

impl Drop for CreationDesk {
    fn drop(&mut self) {
        if !self.video_root.as_os_str().is_empty() {
            let _ = self.vimax().interrupt_all();
        }
    }
}

fn clip_view(task: &ClipTask) -> ClipView {
    ClipView {
        id: task.id.clone(),
        prompt: task.prompt.clone(),
        status: format!("{:?}", task.status).to_lowercase(),
        progress: task.progress,
        media: task.media_path.clone(),
        error: task.error.clone().unwrap_or_default(),
        aspect: task.aspect_ratio.clone(),
        duration: task.duration_secs,
        references: task.reference_paths.clone(),
        model: task.model.clone(),
        resolution: task.resolution.clone(),
        created_at: task.created_at,
    }
}

fn replace_mention_query(text: &str, token: &str) -> String {
    if let Some(at) = text.rfind('@') {
        let after = &text[at + 1..];
        if !after.chars().any(char::is_whitespace) {
            let mut out = text[..at].to_string();
            out.push_str(token);
            return out;
        }
    }
    let mut out = text.to_string();
    if !out.is_empty() && !out.ends_with(char::is_whitespace) {
        out.push(' ');
    }
    out.push_str(token);
    out
}

fn materialize_mentions(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find("@图片") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "@图片".len()..];
        let digits: String =
            after.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            out.push_str("@图片");
            rest = after;
        } else {
            out.push_str("图片");
            out.push_str(&digits);
            rest = &after[digits.len()..];
        }
    }
    out.push_str(rest);
    out
}

fn compose_clip_prompt(user_prompt: &str, style_prompt: &str) -> String {
    let look = style_prompt.trim();
    let text = user_prompt.trim();
    if look.is_empty() {
        return text.to_string();
    }
    if text.is_empty() {
        return look.to_string();
    }
    if text.contains(look) {
        text.to_string()
    } else {
        format!("{look}\n\n{text}")
    }
}

fn append_image_legend(prompt: &str, references: &[String]) -> String {
    if references.is_empty() {
        return prompt.to_string();
    }
    let names: Vec<String> = references
        .iter()
        .enumerate()
        .map(|(index, path)| {
            Path::new(path)
                .file_stem()
                .and_then(|value| value.to_str())
                .filter(|name| !name.trim().is_empty())
                .map_or_else(
                    || format!("参考图{}", index + 1),
                    ToOwned::to_owned,
                )
        })
        .collect();
    let plate_only = names
        .iter()
        .all(|name| name.starts_with("参考图") || name.starts_with("图片"));
    if plate_only {
        let labels = (1..=references.len())
            .map(|index| format!("图片{index}"))
            .collect::<Vec<_>>()
            .join("、");
        return format!(
            "{prompt}\n\n图片对照：{labels} 是用户上传的角色外观参考（可含三视图或服饰变体）。请锁定剧本中已有角色的外观，不要把这些标签当成新角色名。"
        );
    }
    let legend = names
        .iter()
        .enumerate()
        .map(|(index, name)| format!("图片{} → {name}", index + 1))
        .collect::<Vec<_>>()
        .join("；");
    format!("{prompt}\n\n图片对照：{legend}")
}

fn usable_upload(path: &str) -> bool {
    let path = Path::new(path);
    if !flowy_core::fs::is_file(path) {
        return false;
    }
    if flowy_core::fs::metadata(path)
        .is_ok_and(|meta| meta.len() > 25 * 1024 * 1024)
    {
        return false;
    }
    is_image_upload(path) || is_document_path(path)
}

fn is_document(path: &str) -> bool {
    is_document_path(Path::new(path))
}

fn is_document_path(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "txt" | "md" | "markdown" | "json" | "csv" | "srt" | "vtt"
            )
        })
}

fn is_image_upload(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|ext| {
            matches!(
                ext.to_ascii_lowercase().as_str(),
                "png" | "jpg" | "jpeg" | "webp"
            )
        })
}

fn retarget_mentions_after_remove(
    text: &str,
    removed_index: usize,
    old_count: usize,
) -> String {
    let removed_n = removed_index + 1;
    let mut out = String::new();
    let mut rest = text;
    while let Some(pos) = rest.find("@图片") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + "@图片".len()..];
        let digits: String =
            after.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(n) = digits.parse::<usize>() {
            if n == removed_n {
                rest = &after[digits.len()..];
                continue;
            }
            if n > removed_n && n <= old_count {
                out.push_str("@图片");
                out.push_str(&(n - 1).to_string());
                rest = &after[digits.len()..];
                continue;
            }
        }
        out.push_str("@图片");
        rest = after;
    }
    out.push_str(rest);
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn clip_cover(media: &str) -> String {
    if media.is_empty() {
        return String::new();
    }
    let path = Path::new(media);
    let jpg = path.with_extension("jpg");
    if flowy_core::fs::is_file(&jpg) {
        return jpg.to_string_lossy().into_owned();
    }
    media.to_string()
}

fn localize_media(video_root: &Path, url: &str, name: &str) -> String {
    if url.trim().is_empty() {
        return String::new();
    }
    if flowy_core::fs::is_file(Path::new(url)) {
        return url.to_string();
    }
    let dest = video_root.join("tv-scratch").join(name);
    if flowy_core::fs::is_file(&dest) {
        return dest.to_string_lossy().into_owned();
    }
    if TvClient::new(None).download_preview(url, &dest).is_ok() {
        dest.to_string_lossy().into_owned()
    } else {
        url.to_string()
    }
}

fn request_aspect(aspect: &str) -> String {
    if aspect.trim() == "smart" || aspect.trim().is_empty() {
        "16:9".into()
    } else {
        aspect.to_string()
    }
}

fn clamp_duration(model: &str, secs: u32) -> u32 {
    let key = model
        .to_ascii_lowercase()
        .replace(['_', '.', ' ', '/'], "-");
    let (min, max, default) = if key.contains("wan3") || key.contains("wan-3-0")
    {
        (2, 30, 5)
    } else if key.contains("minimax") && key.contains("h3") {
        (4, 15, 5)
    } else if key.contains("seedance") {
        (5, 15, 6)
    } else {
        (4, 15, 6)
    };
    if secs < min || secs > max {
        default
    } else {
        secs
    }
}

fn hub_skill_card(item: flowy_tv::CloudSkill) -> HubSkillCard {
    HubSkillCard {
        id: item.id,
        name: item.name,
        display_name: item.display_name,
        description: item.description,
        status: item.status,
        liked: item.liked,
        like_count: item.like_count,
        install_count: item.install_count,
    }
}

fn tv_card(item: flowy_tv::TvVideo) -> TvCard {
    TvCard {
        id: item.id,
        title: item.title,
        cover: item.cover_url,
        workflow: item.workflow,
        likes: item.like_count,
        preview: item.preview_url.unwrap_or_default(),
        liked: item.liked,
        is_mine: item.is_mine,
        author: item.author.name,
        description: item.description.unwrap_or_default(),
        status: item.status,
    }
}

fn campaign_card(item: flowy_tv::CampaignItem) -> CampaignCard {
    let poster = item.poster();
    CampaignCard {
        id: item.id,
        title: item.title,
        media_url: item.media_url,
        poster,
        start_at: item.start_at,
        end_at: item.end_at,
        show_in_list: item.show_in_list,
        link_url: item.link_url.unwrap_or_default(),
        media_type: item.media_type,
    }
}

fn normalize_model_key(id: &str) -> String {
    id.to_ascii_lowercase()
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect()
}

fn filter_image_models(models: Vec<String>) -> Vec<String> {
    let allowed = [
        "doubaoseedream50flash",
        "doubaoseedream50lite",
        "doubaoseedream50pro",
        "seedream50flash",
        "seedream50lite",
        "seedream50pro",
    ];
    let filtered = models
        .iter()
        .filter(|id| {
            let key = normalize_model_key(id);
            allowed.iter().any(|needle| key.contains(needle))
        })
        .cloned()
        .collect::<Vec<_>>();
    if filtered.is_empty() {
        models
    } else {
        filtered
    }
}

fn pick_default_video(models: &[String]) -> Option<String> {
    if models.is_empty() {
        return None;
    }
    let wan = models
        .iter()
        .filter(|id| {
            let key = normalize_model_key(id);
            key.contains("wan30") || key.contains("wan3")
        })
        .cloned()
        .collect::<Vec<_>>();
    wan.iter()
        .find(|id| !normalize_model_key(id).contains("prime"))
        .cloned()
        .or_else(|| wan.first().cloned())
        .or_else(|| models.first().cloned())
}

fn pick_default_llm(models: &[String]) -> Option<String> {
    models
        .iter()
        .find(|id| normalize_model_key(id).contains("deepseekv4pro"))
        .cloned()
        .or_else(|| models.first().cloned())
}

fn model_ids(
    client: &flowy_auth::AuthClient,
    token: &str,
    category: u8,
) -> Vec<String> {
    client
        .available_models_category(token, category)
        .map_or_else(
            |_| Vec::new(),
            |models| {
                models
                    .cloud
                    .into_iter()
                    .map(|model| {
                        if model.id.is_empty() {
                            model.name
                        } else {
                            model.id
                        }
                    })
                    .filter(|id| !id.is_empty())
                    .collect()
            },
        )
}

fn run_blocking<T, F>(
    runtime: Option<Arc<tokio::runtime::Runtime>>,
    work: F,
) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    let Some(runtime) = runtime else {
        return work();
    };
    let handle = Arc::clone(&runtime);
    runtime.block_on(async move {
        handle
            .spawn_blocking(work)
            .await
            .unwrap_or_else(|_| Err("video worker join failed".into()))
    })
}
