//! Session index at `{data}/video/vimax/.vimax/sessions.json`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::domain::{CreateSession, WorkflowKind};
use crate::error::{VimaxError, VimaxResult};
use crate::progress::{RunStatus, RunStatusFile};
use crate::shot::RenderMode;

pub const RUN_STATUS_FILENAME: &str = "run_status.json";
const TITLE_MAX: usize = 80;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionRecord {
    #[serde(rename = "id", alias = "session_id")]
    pub session_id: String,
    pub working_dir: String,
    #[serde(default)]
    pub title: String,
    pub workflow: WorkflowKind,
    #[serde(default)]
    pub idea: String,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub novel_text: String,
    #[serde(default)]
    pub user_requirement: String,
    #[serde(default)]
    pub style: String,
    #[serde(default)]
    pub aspect_ratio: String,
    #[serde(default)]
    pub llm_model: String,
    #[serde(default)]
    pub image_model: String,
    #[serde(default)]
    pub video_model: String,
    #[serde(default)]
    pub resolution: String,
    #[serde(default)]
    pub render_mode: String,
    #[serde(default)]
    pub auto_plan: bool,
    #[serde(default)]
    pub vertical_skill_ids: Vec<String>,
    #[serde(default)]
    pub target_duration_secs: Option<u32>,
    #[serde(default)]
    pub fps: u32,
    #[serde(default)]
    pub credits_consumed: i64,
    #[serde(default)]
    pub created_at: i64,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SessionIndexFile {
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
}

#[derive(Debug, Clone)]
pub struct SessionSummary {
    pub session_id: String,
    pub title: String,
    pub workflow: WorkflowKind,
    pub status: RunStatus,
    pub updated_at: i64,
    pub cover_path: String,
    pub final_video: String,
}

#[derive(Debug, Clone)]
pub struct SessionStore {
    root: PathBuf,
}

impl SessionStore {
    #[must_use]
    pub fn new(video_root: impl Into<PathBuf>) -> Self {
        Self {
            root: video_root.into().join("vimax"),
        }
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn ensure_layout(&self) -> VimaxResult<()> {
        flowy_core::fs::create_dir_all(self.root.join(".vimax"))?;
        flowy_core::fs::create_dir_all(self.root.join(".working_dir"))?;
        flowy_core::fs::create_dir_all(self.root.join("skills").join("user"))?;
        flowy_core::fs::create_dir_all(self.root.join("skills").join("hub"))?;
        Ok(())
    }

    fn index_path(&self) -> PathBuf {
        self.root.join(".vimax").join("sessions.json")
    }

    pub fn load_index(&self) -> VimaxResult<SessionIndexFile> {
        self.ensure_layout()?;
        let path = self.index_path();
        if !flowy_core::fs::is_file(&path) {
            return Ok(SessionIndexFile::default());
        }
        let text = flowy_core::fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn save_index(&self, index: &SessionIndexFile) -> VimaxResult<()> {
        self.ensure_layout()?;
        let bytes = serde_json::to_vec_pretty(index)?;
        flowy_core::persistence::atomic_write(&self.index_path(), &bytes)?;
        Ok(())
    }

    pub fn working_dir(&self, session_id: &str) -> PathBuf {
        self.root.join(".working_dir").join(session_id)
    }

    pub fn create(&self, input: CreateSession) -> VimaxResult<SessionRecord> {
        let mut index = self.load_index()?;
        let session_id = Uuid::now_v7().to_string();
        let session_root = self.working_dir(&session_id);
        let working = session_root.join(input.workflow.as_str());
        flowy_core::fs::create_dir_all(&working)?;
        flowy_core::fs::create_dir_all(
            session_root.join("references").join("photos"),
        )?;
        let now = now_secs();
        let title = normalize_title(&input.title, &input);
        let record = SessionRecord {
            session_id,
            working_dir: working.to_string_lossy().into_owned(),
            title,
            workflow: input.workflow,
            idea: input.idea,
            script: input.script,
            novel_text: input.novel_text,
            user_requirement: input.user_requirement,
            style: input.style,
            aspect_ratio: if input.aspect_ratio.trim().is_empty() {
                "16:9".into()
            } else {
                input.aspect_ratio
            },
            llm_model: input.llm_model,
            image_model: input.image_model,
            video_model: input.video_model,
            resolution: input.resolution,
            render_mode: RenderMode::parse(&input.render_mode).as_str().into(),
            auto_plan: input.auto_plan,
            vertical_skill_ids: input.vertical_skill_ids,
            target_duration_secs: input.target_duration_secs,
            fps: if input.fps == 0 { 24 } else { input.fps },
            credits_consumed: 0,
            created_at: now,
            updated_at: now,
        };
        write_status(&working, &RunStatusFile::default())?;
        index.sessions.push(record.clone());
        self.save_index(&index)?;
        Ok(record)
    }

    pub fn get(&self, session_id: &str) -> VimaxResult<SessionRecord> {
        self.load_index()?
            .sessions
            .into_iter()
            .find(|row| row.session_id == session_id)
            .ok_or_else(|| {
                VimaxError::InvalidParams("session not found".into())
            })
    }

    pub fn update(&self, record: &SessionRecord) -> VimaxResult<()> {
        let mut index = self.load_index()?;
        if let Some(slot) = index
            .sessions
            .iter_mut()
            .find(|row| row.session_id == record.session_id)
        {
            *slot = record.clone();
            slot.updated_at = now_secs();
        }
        self.save_index(&index)
    }

    pub fn delete(&self, session_id: &str) -> VimaxResult<()> {
        let mut index = self.load_index()?;
        index.sessions.retain(|row| row.session_id != session_id);
        self.save_index(&index)?;
        let session_root = self.working_dir(session_id);
        if flowy_core::fs::is_dir(&session_root) {
            flowy_core::fs::remove_dir_all(&session_root)?;
        }
        Ok(())
    }

    pub fn list(&self) -> VimaxResult<Vec<SessionSummary>> {
        let index = self.load_index()?;
        let mut rows = Vec::new();
        for record in index.sessions {
            let working = PathBuf::from(&record.working_dir);
            let status = read_status(&working).unwrap_or_default();
            if !status.status.is_active() {
                let _ = crate::film::restore_session_live_film(&working);
            }
            rows.push(SessionSummary {
                session_id: record.session_id,
                title: record.title,
                workflow: record.workflow,
                status: status.status,
                updated_at: record.updated_at,
                cover_path: crate::film::live_cover_path(&working)
                    .to_string_lossy()
                    .into_owned(),
                final_video: working
                    .join(crate::shot::FINAL_VIDEO_FILENAME)
                    .to_string_lossy()
                    .into_owned(),
            });
        }
        rows.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
        Ok(rows)
    }

    pub fn interrupt_all(&self) -> VimaxResult<()> {
        let index = self.load_index()?;
        for record in index.sessions {
            let working = PathBuf::from(&record.working_dir);
            let mut status = read_status(&working).unwrap_or_default();
            if status.status.is_active() {
                status.status = RunStatus::Interrupted;
                status.message = crate::progress::INTERRUPTED_SUMMARY.into();
                write_status(&working, &status)?;
            }
        }
        Ok(())
    }
}

pub fn read_status(working: &Path) -> VimaxResult<RunStatusFile> {
    let path = working.join(RUN_STATUS_FILENAME);
    if !flowy_core::fs::is_file(&path) {
        return Ok(RunStatusFile::default());
    }
    let text = flowy_core::fs::read_to_string(&path)?;
    Ok(serde_json::from_str(&text)?)
}

pub fn write_status(working: &Path, status: &RunStatusFile) -> VimaxResult<()> {
    flowy_core::fs::create_dir_all(working)?;
    let bytes = serde_json::to_vec_pretty(status)?;
    flowy_core::persistence::atomic_write(
        &working.join(RUN_STATUS_FILENAME),
        &bytes,
    )?;
    Ok(())
}

fn normalize_title(title: &str, input: &CreateSession) -> String {
    let raw = if title.trim().is_empty() {
        first_line(&input.idea)
            .or_else(|| first_line(&input.script))
            .or_else(|| first_line(&input.novel_text))
            .unwrap_or_else(|| "Untitled".into())
    } else {
        title.trim().to_string()
    };
    raw.chars().take(TITLE_MAX).collect()
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    if line.is_empty() {
        None
    } else {
        Some(line.to_string())
    }
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}
