//! Plain snapshot the studio draws. The host fills it from the creation store.

use std::sync::Arc;

use gpui::{RenderImage, SharedString};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioPlace {
    Shelf,
    Project,
    Episode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StudioStep {
    Script,
    Assets,
    Video,
    Export,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioAction {
    OpenProject(String),
    Back,
    NewProject,
    PickAspect(String),
    PickStyle(String),
    OpenEpisode(String),
    SelectStep(StudioStep),
    ShowLibrary(bool),
    SaveScript,
    Rewrite,
    Extract,
    BreakStoryboard,
    GenerateImage(String),
    UploadImage(String),
    InsertMention(String),
    GenerateVideo(String),
    BatchVideo,
    AdoptTake(String),
    Recover(String),
    ForceNew(String),
    Cancel(String),
    Play(String),
    Export,
    ToggleBurn,
    SetStatus(String),
    RefreshAccount,
    PickImageModel(String),
    PickImageSize(String),
    PickVideoModel(String),
    PickVideoResolution(String),
    PickTextModel(String),
    SetAutomatic(bool),
    PickMediaKind(String),
    PickSmartAspect,
    ModelMenuChanged,
}

#[derive(Clone, Debug)]
pub struct StudioLabels {
    pub lead: SharedString,
    pub empty_title: SharedString,
    pub empty_body: SharedString,
    pub new_project: SharedString,
    pub open: SharedString,
    pub back: SharedString,
    pub episodes: SharedString,
    pub library: SharedString,
    pub new_episode: SharedString,
    pub script: SharedString,
    pub assets: SharedString,
    pub video: SharedString,
    pub export_step: SharedString,
    pub save: SharedString,
    pub rewrite: SharedString,
    pub extract: SharedString,
    pub generate_image: SharedString,
    pub generate_video: SharedString,
    pub batch: SharedString,
    pub recover: SharedString,
    pub force_new: SharedString,
    pub cancel: SharedString,
    pub play: SharedString,
    pub burn_subtitles: SharedString,
    pub tasks: SharedString,
    pub balance: SharedString,
    pub sign_in: SharedString,
    pub no_script: SharedString,
    pub primary: SharedString,
    pub mention: SharedString,
    pub duration: SharedString,
    pub aspect: SharedString,
    pub style: SharedString,
    pub status_draft: SharedString,
    pub status_active: SharedString,
    pub status_completed: SharedString,
    pub export_run: SharedString,
    pub missing_ffmpeg: SharedString,
    pub credits_low: SharedString,
    pub unknown_submit: SharedString,
    pub talk: SharedString,
    pub title_hint: SharedString,
    pub upload: SharedString,
    pub path_hint: SharedString,
    pub guide_shelf: SharedString,
    pub guide_script: SharedString,
    pub guide_assets: SharedString,
    pub guide_video: SharedString,
    pub guide_export: SharedString,
    pub state_waiting: SharedString,
    pub state_running: SharedString,
    pub state_ready: SharedString,
    pub state_failed: SharedString,
    pub batch_done: SharedString,
    pub split: SharedString,
    pub confirm: SharedString,
    pub refresh: SharedString,
    pub adopt: SharedString,
    pub kind_character: SharedString,
    pub kind_scene: SharedString,
    pub kind_prop: SharedString,
    pub kind_other: SharedString,
    pub kind_speech: SharedString,
    pub style_ink: SharedString,
    pub style_daylight: SharedString,
    pub style_night: SharedString,
    pub image_model: SharedString,
    pub image_size: SharedString,
    pub video_model: SharedString,
    pub video_resolution: SharedString,
    pub text_model: SharedString,
    pub prefs_auto: SharedString,
    pub prefs_smart: SharedString,
    pub prefs_image: SharedString,
    pub prefs_video: SharedString,
    pub prefs_aspect: SharedString,
    pub prefs_hint: SharedString,
    pub prefs_model_resolution: SharedString,
    pub prefs_planning: SharedString,
    pub prefs_customize: SharedString,
    pub prefs_none: SharedString,
    pub stage_submit: SharedString,
    pub stage_poll: SharedString,
    pub stage_download: SharedString,
    pub stage_save: SharedString,
    pub continue_shot: SharedString,
    pub models: SharedString,
    pub model_pick: SharedString,
    pub model_empty: SharedString,
    pub picture_note: SharedString,
    pub shot_note: SharedString,
    pub sent_prompt: SharedString,
    pub fail_picture: SharedString,
    pub fail_video: SharedString,
    pub state_picture: SharedString,
    pub state_drawing: SharedString,
    pub state_shooting: SharedString,
    pub state_clip: SharedString,
    pub next_cast: SharedString,
    pub next_board: SharedString,
    pub next_film: SharedString,
    pub guide_episodes: SharedString,
    pub prev_picture: SharedString,
    pub seconds: SharedString,
    pub close_preview: SharedString,
    pub export_empty: SharedString,
    pub rewrite_saved: SharedString,
    pub fault_store: SharedString,
    pub fault_json: SharedString,
    pub fault_upload: SharedString,
    pub fault_export: SharedString,
    pub fault_sensitive: SharedString,
    pub picture_kind: SharedString,
    pub shot_kind: SharedString,
    pub shots_unit: SharedString,
}

#[derive(Clone, Debug)]
pub struct ProjectCard {
    pub id: SharedString,
    pub title: SharedString,
    pub aspect: SharedString,
    pub style: SharedString,
    pub status: SharedString,
    pub episodes: SharedString,
}

#[derive(Clone, Debug)]
pub struct EpisodeCard {
    pub id: SharedString,
    pub title: SharedString,
    pub detail: SharedString,
}

#[derive(Clone, Debug)]
pub struct AssetCard {
    pub id: SharedString,
    pub kind: SharedString,
    pub name: SharedString,
    pub image_rel: Option<String>,
    pub state: SharedString,
    pub picture_prompt: SharedString,
    pub appearance: SharedString,
    pub error: SharedString,
}

#[derive(Clone, Debug)]
pub struct TakeCard {
    pub id: SharedString,
    pub label: SharedString,
    pub primary: bool,
    pub poster_rel: Option<String>,
    pub media_rel: String,
}

#[derive(Clone, Debug)]
pub struct SegmentCard {
    pub id: SharedString,
    pub title: SharedString,
    pub prompt: SharedString,
    pub story: SharedString,
    pub mood: SharedString,
    pub duration: SharedString,
    pub state: SharedString,
    pub join: SharedString,
    pub error: SharedString,
    pub mentions: Vec<SharedString>,
    pub takes: Vec<TakeCard>,
}

#[derive(Clone, Debug)]
pub struct FilmCard {
    pub id: SharedString,
    pub rel: SharedString,
    pub status: SharedString,
}

#[derive(Clone, Debug)]
pub struct TaskCard {
    pub id: SharedString,
    pub title: SharedString,
    pub kind: SharedString,
    pub stage: SharedString,
    pub error: SharedString,
    pub prompt_preview: SharedString,
    pub asset_id: SharedString,
    pub segment_id: SharedString,
    pub can_recover: bool,
    pub can_force: bool,
    pub can_cancel: bool,
}

#[derive(Clone, Debug)]
pub struct ModelChoice {
    pub id: SharedString,
    pub name: SharedString,
    pub detail: SharedString,
    pub locked: bool,
    pub badge: SharedString,
}

#[derive(Clone, Debug, Default)]
pub struct AccountStrip {
    pub balance: Option<i64>,
    pub image_model: SharedString,
    pub video_model: SharedString,
    pub text_model: SharedString,
    pub image_choices: Vec<ModelChoice>,
    pub video_choices: Vec<ModelChoice>,
    pub text_choices: Vec<ModelChoice>,
    pub signed_in: bool,
}

#[derive(Clone, Debug)]
pub struct StudioSnapshot {
    pub place: StudioPlace,
    pub step: StudioStep,
    pub library: bool,
    pub burn: bool,
    pub title: SharedString,
    pub aspect: SharedString,
    pub automatic: bool,
    pub smart_aspect: bool,
    pub media_kind: SharedString,
    pub image_size: SharedString,
    pub video_resolution: SharedString,
    pub video_resolutions: Vec<SharedString>,
    pub style: SharedString,
    pub status: SharedString,
    pub notice: SharedString,
    pub script: String,
    pub script_generation: u64,
    pub projects: Vec<ProjectCard>,
    pub episodes: Vec<EpisodeCard>,
    pub assets: Vec<AssetCard>,
    pub segments: Vec<SegmentCard>,
    pub films: Vec<FilmCard>,
    pub tasks: Vec<TaskCard>,
    pub account: AccountStrip,
    pub opus_root: String,
}

impl Default for StudioSnapshot {
    fn default() -> Self {
        Self {
            place: StudioPlace::Shelf,
            step: StudioStep::Script,
            library: false,
            burn: false,
            title: SharedString::default(),
            aspect: SharedString::from("9:16"),
            automatic: false,
            smart_aspect: false,
            media_kind: SharedString::from("video"),
            image_size: SharedString::from("2K"),
            video_resolution: SharedString::from("720p"),
            video_resolutions: vec![
                "480p".into(),
                "720p".into(),
                "1080p".into(),
            ],
            style: SharedString::from("ink"),
            status: SharedString::from("draft"),
            notice: SharedString::default(),
            script: String::new(),
            script_generation: 0,
            projects: Vec::new(),
            episodes: Vec::new(),
            assets: Vec::new(),
            segments: Vec::new(),
            films: Vec::new(),
            tasks: Vec::new(),
            account: AccountStrip::default(),
            opus_root: String::new(),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ImageCache {
    pub rel: String,
    pub image: Arc<RenderImage>,
}
