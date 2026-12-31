//! Host-facing `ViMax` service. One job per session.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::backends::PipelineBackends;
use crate::domain::CreateSession;
use crate::error::{VimaxError, VimaxResult};
use crate::pipeline::{
    load_packet, load_storyboard, plan_session, render_session, render_shot,
    save_storyboard, write_packet,
};
use crate::progress::{RunStatus, RunStatusFile};
use crate::session::{
    SessionRecord, SessionStore, SessionSummary, read_status, write_status,
};
use crate::shot::{ShotPacket, ShotPacketPatch, ShotReviewDecision};

pub struct VimaxService {
    store: SessionStore,
    ffmpeg: Option<PathBuf>,
    jobs: Mutex<HashMap<String, Arc<AtomicBool>>>,
    reviews: Mutex<HashMap<String, ShotReviewDecision>>,
}

impl std::fmt::Debug for VimaxService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VimaxService")
            .field("store", &self.store)
            .field("ffmpeg", &self.ffmpeg)
            .finish_non_exhaustive()
    }
}

impl VimaxService {
    #[must_use]
    pub fn new(
        video_root: impl Into<PathBuf>,
        ffmpeg: Option<PathBuf>,
    ) -> Self {
        Self {
            store: SessionStore::new(video_root),
            ffmpeg,
            jobs: Mutex::new(HashMap::new()),
            reviews: Mutex::new(HashMap::new()),
        }
    }

    #[must_use]
    pub const fn store(&self) -> &SessionStore {
        &self.store
    }

    pub fn create_session(
        &self,
        input: CreateSession,
    ) -> VimaxResult<SessionRecord> {
        self.store.create(input)
    }

    pub fn list_sessions(&self) -> VimaxResult<Vec<SessionSummary>> {
        self.store.list()
    }

    pub fn get_session(&self, id: &str) -> VimaxResult<SessionRecord> {
        self.store.get(id)
    }

    pub fn delete_session(&self, id: &str) -> VimaxResult<()> {
        self.cancel(id)?;
        self.store.delete(id)
    }

    pub fn rename(&self, id: &str, title: &str) -> VimaxResult<()> {
        let mut record = self.store.get(id)?;
        record.title = title.chars().take(80).collect();
        self.store.update(&record)
    }

    pub fn update_brief(
        &self,
        id: &str,
        brief: &str,
        settings: &SessionRecord,
    ) -> VimaxResult<()> {
        let mut record = self.store.get(id)?;
        match record.workflow {
            crate::domain::WorkflowKind::Idea2Video => {
                record.idea = brief.to_string();
            }
            crate::domain::WorkflowKind::Script2Video => {
                record.script = brief.to_string();
            }
            crate::domain::WorkflowKind::Novel2Video => {
                record.novel_text = brief.to_string();
            }
        }
        if !settings.style.trim().is_empty() {
            record.style.clone_from(&settings.style);
        }
        if !settings.aspect_ratio.trim().is_empty() {
            record.aspect_ratio.clone_from(&settings.aspect_ratio);
        }
        record.llm_model.clone_from(&settings.llm_model);
        record.image_model.clone_from(&settings.image_model);
        record.video_model.clone_from(&settings.video_model);
        if !settings.resolution.trim().is_empty() {
            record.resolution.clone_from(&settings.resolution);
        }
        if settings.fps > 0 {
            record.fps = settings.fps;
        }
        self.store.update(&record)
    }

    pub fn status(&self, id: &str) -> VimaxResult<RunStatusFile> {
        let record = self.store.get(id)?;
        let working = Path::new(&record.working_dir);
        let status = read_status(working)?;
        if !status.status.is_active() {
            let _ = crate::film::restore_session_live_film(working);
        }
        Ok(status)
    }

    pub fn storyboard(&self, id: &str) -> VimaxResult<Vec<ShotPacket>> {
        let record = self.store.get(id)?;
        load_storyboard(Path::new(&record.working_dir))
    }

    pub fn shot(&self, id: &str, idx: i32) -> VimaxResult<ShotPacket> {
        let record = self.store.get(id)?;
        load_packet(Path::new(&record.working_dir), idx)
    }

    pub fn patch_shot(
        &self,
        id: &str,
        idx: i32,
        patch: ShotPacketPatch,
    ) -> VimaxResult<ShotPacket> {
        let record = self.store.get(id)?;
        let status = read_status(Path::new(&record.working_dir))?;
        if status.status == RunStatus::Planning {
            return Err(VimaxError::InvalidParams(
                "cannot edit shots while planning".into(),
            ));
        }
        let working = PathBuf::from(&record.working_dir);
        let mut shot = load_packet(&working, idx)?;
        if let Some(prompt) = patch.prompt {
            shot.prompt = prompt;
        }
        if let Some(desc) = patch.visual_desc {
            shot.visual_desc = desc;
        }
        if let Some(duration) = patch.duration_secs {
            shot.duration_secs = duration;
        }
        write_packet(&working, &shot)?;
        let mut board = load_storyboard(&working)?;
        if let Some(slot) = board.iter_mut().find(|row| row.idx == idx) {
            *slot = shot.clone();
        }
        save_storyboard(&working, &board)?;
        Ok(shot)
    }

    pub fn add_shot_ref(
        &self,
        id: &str,
        idx: i32,
        path: &str,
    ) -> VimaxResult<ShotPacket> {
        let record = self.store.get(id)?;
        let status = read_status(Path::new(&record.working_dir))?;
        if status.status == RunStatus::Planning {
            return Err(VimaxError::InvalidParams(
                "cannot edit shots while planning".into(),
            ));
        }
        let working = PathBuf::from(&record.working_dir);
        let mut shot = load_packet(&working, idx)?;
        if shot.refs.len() >= 9 {
            return Err(VimaxError::InvalidParams(
                "shot image refs are capped at 9".into(),
            ));
        }
        if !crate::media::is_usable_image(Path::new(path)) {
            return Err(VimaxError::InvalidParams(
                "shot reference must be a usable image".into(),
            ));
        }
        let stored = copy_shot_ref(&working, idx, path)?;
        if !shot.refs.iter().any(|item| item.path == stored) {
            shot.refs.push(crate::shot::ShotRef {
                id: format!("ref{}", shot.refs.len() + 1),
                path: stored,
                label: Path::new(path)
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("ref")
                    .to_string(),
            });
        }
        write_packet(&working, &shot)?;
        let mut board = load_storyboard(&working)?;
        if let Some(slot) = board.iter_mut().find(|row| row.idx == idx) {
            *slot = shot.clone();
        }
        save_storyboard(&working, &board)?;
        Ok(shot)
    }

    pub fn remove_shot_ref(
        &self,
        id: &str,
        idx: i32,
        path: &str,
    ) -> VimaxResult<ShotPacket> {
        let record = self.store.get(id)?;
        let status = read_status(Path::new(&record.working_dir))?;
        if status.status == RunStatus::Planning {
            return Err(VimaxError::InvalidParams(
                "cannot edit shots while planning".into(),
            ));
        }
        let working = PathBuf::from(&record.working_dir);
        let mut shot = load_packet(&working, idx)?;
        shot.refs.retain(|item| item.path != path);
        write_packet(&working, &shot)?;
        let mut board = load_storyboard(&working)?;
        if let Some(slot) = board.iter_mut().find(|row| row.idx == idx) {
            *slot = shot.clone();
        }
        save_storyboard(&working, &board)?;
        Ok(shot)
    }

    pub fn set_render_mode(&self, id: &str, mode: &str) -> VimaxResult<()> {
        let mut record = self.store.get(id)?;
        record.render_mode =
            crate::shot::RenderMode::parse(mode).as_str().into();
        self.store.update(&record)
    }

    pub fn select_take(
        &self,
        id: &str,
        idx: i32,
        take_id: &str,
    ) -> VimaxResult<ShotPacket> {
        let record = self.store.get(id)?;
        let working = PathBuf::from(&record.working_dir);
        let mut shot = load_packet(&working, idx)?;
        if !shot.select_take(take_id) {
            return Err(VimaxError::InvalidParams("take not found".into()));
        }
        write_packet(&working, &shot)?;
        let mut board = load_storyboard(&working)?;
        if let Some(slot) = board.iter_mut().find(|row| row.idx == idx) {
            *slot = shot.clone();
        }
        save_storyboard(&working, &board)?;
        let _ = reconcat_film(&record, &working, self.ffmpeg.as_deref());
        Ok(shot)
    }

    pub fn list_films(&self, id: &str) -> VimaxResult<Vec<(u32, PathBuf)>> {
        let record = self.store.get(id)?;
        let working = crate::layout::film_root(
            Path::new(&record.working_dir),
            record.workflow,
        );
        Ok(crate::film::list_films(&working))
    }

    pub fn select_film(&self, id: &str, version: u32) -> VimaxResult<PathBuf> {
        let record = self.store.get(id)?;
        let working = crate::layout::film_root(
            Path::new(&record.working_dir),
            record.workflow,
        );
        crate::film::select_film(&working, version)
    }

    pub fn interrupt_all(&self) -> VimaxResult<()> {
        if let Ok(jobs) = self.jobs.lock() {
            for flag in jobs.values() {
                flag.store(true, Ordering::SeqCst);
            }
        }
        self.store.interrupt_all()
    }

    pub fn cancel(&self, id: &str) -> VimaxResult<()> {
        if let Ok(jobs) = self.jobs.lock()
            && let Some(flag) = jobs.get(id)
        {
            flag.store(true, Ordering::SeqCst);
        }
        let record = self.store.get(id)?;
        let working = PathBuf::from(&record.working_dir);
        let mut status = read_status(&working)?;
        if status.status.is_active() {
            status.status = RunStatus::Cancelled;
            write_status(&working, &status)?;
        }
        Ok(())
    }

    pub fn submit_review(
        &self,
        id: &str,
        decision: ShotReviewDecision,
    ) -> VimaxResult<()> {
        if let Ok(mut reviews) = self.reviews.lock() {
            reviews.insert(id.to_string(), decision);
        }
        Ok(())
    }

    pub fn plan(
        &self,
        id: &str,
        backends: &PipelineBackends<'_>,
    ) -> VimaxResult<Vec<ShotPacket>> {
        let flag = self.begin_job(id)?;
        let mut record = self.store.get(id)?;
        let result = plan_session(&mut record, backends, &flag);
        if result.is_ok() {
            self.store.update(&record)?;
        } else if let Err(error) = &result
            && !matches!(error, VimaxError::Cancelled)
        {
            self.fail(id, error)?;
        }
        self.end_job(id);
        result
    }

    pub fn continue_run(
        &self,
        id: &str,
        backends: &PipelineBackends<'_>,
    ) -> VimaxResult<ContinueOutcome> {
        let board = self.storyboard(id)?;
        if board.is_empty() {
            let shots = self.plan(id, backends)?;
            return Ok(ContinueOutcome::Planned(shots));
        }
        let film = self.render(id, backends)?;
        Ok(ContinueOutcome::Rendered(film))
    }

    pub fn render(
        &self,
        id: &str,
        backends: &PipelineBackends<'_>,
    ) -> VimaxResult<PathBuf> {
        let flag = self.begin_job(id)?;
        let record = self.store.get(id)?;
        let service_id = id.to_string();
        let result = render_session(
            &record,
            backends,
            self.ffmpeg.as_deref(),
            &flag,
            &|| self.take_review(&service_id),
        );
        if result.is_ok()
            && let Ok(mut latest) = self.store.get(id)
            && let Ok(status) = self.status(id)
        {
            latest.credits_consumed = status.credits;
            let _ = self.store.update(&latest);
        }
        if let Err(error) = &result
            && !matches!(error, VimaxError::Cancelled)
        {
            self.fail(id, error)?;
        }
        self.end_job(id);
        result
    }

    pub fn retake(
        &self,
        id: &str,
        idx: i32,
        backends: &PipelineBackends<'_>,
    ) -> VimaxResult<ShotPacket> {
        let flag = self.begin_job(id)?;
        let record = self.store.get(id)?;
        let working = crate::layout::film_root(
            Path::new(&record.working_dir),
            record.workflow,
        );
        let mut shot = load_packet(&working, idx)?;
        let shot_video = working
            .join("shots")
            .join(idx.to_string())
            .join("video.mp4");
        if flowy_core::fs::is_file(&shot_video) {
            let _ = flowy_core::fs::remove_file(&shot_video);
        }
        let result = render_shot(
            &record,
            backends,
            &working,
            &mut shot,
            &flag,
            self.ffmpeg.as_deref(),
        );
        self.end_job(id);
        result?;
        let mut board = load_storyboard(&working)?;
        if let Some(slot) = board.iter_mut().find(|row| row.idx == idx) {
            *slot = shot.clone();
        }
        save_storyboard(&working, &board)?;
        let _ = reconcat_film(&record, &working, self.ffmpeg.as_deref());
        Ok(shot)
    }

    pub fn retake_following(
        &self,
        id: &str,
        idx: i32,
        backends: &PipelineBackends<'_>,
    ) -> VimaxResult<PathBuf> {
        let record = self.store.get(id)?;
        let working = crate::layout::film_root(
            Path::new(&record.working_dir),
            record.workflow,
        );
        let mut board = load_storyboard(&working)?;
        for shot in &mut board {
            if shot.idx >= idx {
                shot.status = "pending".into();
                let video = working
                    .join("shots")
                    .join(shot.idx.to_string())
                    .join("video.mp4");
                if flowy_core::fs::is_file(&video) {
                    let _ = flowy_core::fs::remove_file(&video);
                }
            }
        }
        save_storyboard(&working, &board)?;
        self.render(id, backends)
    }

    fn begin_job(&self, id: &str) -> VimaxResult<Arc<AtomicBool>> {
        let mut jobs = self
            .jobs
            .lock()
            .map_err(|_| VimaxError::msg("job lock poisoned"))?;
        if jobs.contains_key(id) {
            return Err(VimaxError::InvalidParams(
                "session already running".into(),
            ));
        }
        let flag = Arc::new(AtomicBool::new(false));
        jobs.insert(id.to_string(), Arc::clone(&flag));
        drop(jobs);
        Ok(flag)
    }

    fn end_job(&self, id: &str) {
        if let Ok(mut jobs) = self.jobs.lock() {
            jobs.remove(id);
        }
        if let Ok(mut reviews) = self.reviews.lock() {
            reviews.remove(id);
        }
    }

    fn take_review(&self, id: &str) -> Option<ShotReviewDecision> {
        self.reviews.lock().ok()?.remove(id)
    }

    fn fail(&self, id: &str, error: &VimaxError) -> VimaxResult<()> {
        let record = self.store.get(id)?;
        let working = PathBuf::from(&record.working_dir);
        let mut status = read_status(&working)?;
        status.status = RunStatus::Failed;
        status.error = Some(error.to_string());
        status.message = error.to_string();
        write_status(&working, &status)
    }
}

fn copy_shot_ref(working: &Path, idx: i32, path: &str) -> VimaxResult<String> {
    let source = PathBuf::from(path);
    let ext = source
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("jpg");
    let dir = working.join("shots").join(idx.to_string()).join("refs");
    flowy_core::fs::create_dir_all(&dir)?;
    let dest = dir.join(format!(
        "ref-{}.{}",
        source
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("image"),
        ext
    ));
    if source != dest {
        flowy_core::fs::copy(&source, &dest)?;
    }
    Ok(dest.to_string_lossy().into_owned())
}

fn reconcat_film(
    record: &SessionRecord,
    working: &Path,
    ffmpeg: Option<&Path>,
) -> VimaxResult<PathBuf> {
    let board = load_storyboard(working)?;
    let clips: Vec<PathBuf> = board
        .iter()
        .map(|shot| {
            let live = working
                .join("shots")
                .join(shot.idx.to_string())
                .join("video.mp4");
            if crate::media::is_usable_video(&live) {
                live
            } else {
                PathBuf::from(&shot.video_path)
            }
        })
        .filter(|path| crate::media::is_usable_video(path))
        .collect();
    if clips.is_empty() {
        return Err(VimaxError::InvalidParams("no clips to concat".into()));
    }
    let film = crate::media::concat_videos_on_canvas(
        ffmpeg,
        &clips,
        working,
        &record.aspect_ratio,
    )?;
    let _ = crate::media::write_cover(ffmpeg, &film, working);
    let _ = crate::film::archive_live_film(working);
    Ok(film)
}

#[derive(Debug)]
pub enum ContinueOutcome {
    Planned(Vec<ShotPacket>),
    Rendered(std::path::PathBuf),
}
