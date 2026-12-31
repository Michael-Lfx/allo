//! `{data}/video/clips/tasks.json` plus local media files.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipStatus {
    Queued,
    Submitting,
    Running,
    Succeeded,
    Failed,
    Canceled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipTask {
    pub id: String,
    pub prompt: String,
    pub model: String,
    pub duration_secs: u32,
    pub aspect_ratio: String,
    pub resolution: String,
    pub reference_paths: Vec<String>,
    pub status: ClipStatus,
    pub progress: f32,
    pub remote_id: Option<i64>,
    pub media_path: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

impl ClipTask {
    #[must_use]
    pub fn draft(
        prompt: impl Into<String>,
        model: impl Into<String>,
        duration_secs: u32,
        aspect_ratio: impl Into<String>,
    ) -> Self {
        let now = chrono::Utc::now().timestamp();
        Self {
            id: Uuid::now_v7().to_string(),
            prompt: prompt.into(),
            model: model.into(),
            duration_secs,
            aspect_ratio: aspect_ratio.into(),
            resolution: "720p".into(),
            reference_paths: Vec::new(),
            status: ClipStatus::Queued,
            progress: 0.0,
            remote_id: None,
            media_path: String::new(),
            error: None,
            created_at: now,
            updated_at: now,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct TaskFile {
    #[serde(default)]
    tasks: Vec<ClipTask>,
}

#[derive(Debug, Clone)]
pub struct ClipStore {
    root: PathBuf,
}

impl ClipStore {
    #[must_use]
    pub fn new(video_root: impl Into<PathBuf>) -> Self {
        Self {
            root: video_root.into().join("clips"),
        }
    }

    pub fn ensure(&self) -> Result<(), String> {
        flowy_core::fs::create_dir_all(self.root.join("media"))
            .map_err(|error| error.to_string())?;
        flowy_core::fs::create_dir_all(self.root.join("scratch"))
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    fn path(&self) -> PathBuf {
        self.root.join("tasks.json")
    }

    pub fn list(&self) -> Result<Vec<ClipTask>, String> {
        self.ensure()?;
        let path = self.path();
        if !flowy_core::fs::is_file(&path) {
            return Ok(Vec::new());
        }
        let text = flowy_core::fs::read_to_string(&path)
            .map_err(|error| error.to_string())?;
        let file: TaskFile =
            serde_json::from_str(&text).map_err(|error| error.to_string())?;
        Ok(file.tasks)
    }

    fn save(&self, tasks: &[ClipTask]) -> Result<(), String> {
        self.ensure()?;
        let bytes = serde_json::to_vec_pretty(&TaskFile {
            tasks: tasks.to_vec(),
        })
        .map_err(|error| error.to_string())?;
        flowy_core::persistence::atomic_write(&self.path(), &bytes)
            .map_err(|error| error.to_string())
    }

    pub fn enqueue(&self, task: ClipTask) -> Result<ClipTask, String> {
        let mut tasks = self.list()?;
        tasks.push(task.clone());
        self.save(&tasks)?;
        Ok(task)
    }

    pub fn get(&self, id: &str) -> Result<ClipTask, String> {
        self.list()?
            .into_iter()
            .find(|task| task.id == id)
            .ok_or_else(|| "clip task not found".into())
    }

    pub fn update(&self, task: &ClipTask) -> Result<(), String> {
        let mut tasks = self.list()?;
        if let Some(slot) = tasks.iter_mut().find(|row| row.id == task.id) {
            *slot = task.clone();
            slot.updated_at = chrono::Utc::now().timestamp();
        }
        self.save(&tasks)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        let mut tasks = self.list()?;
        tasks.retain(|task| task.id != id);
        self.save(&tasks)
    }

    pub fn mark_submitting(&self, id: &str) -> Result<(), String> {
        let mut task = self.get(id)?;
        task.status = ClipStatus::Submitting;
        self.update(&task)
    }

    pub fn mark_running(&self, id: &str, remote_id: i64) -> Result<(), String> {
        let mut task = self.get(id)?;
        task.status = ClipStatus::Running;
        task.remote_id = Some(remote_id);
        task.progress = 0.1;
        self.update(&task)
    }

    #[must_use]
    pub fn media_path(&self, id: &str) -> PathBuf {
        self.root.join("media").join(format!("{id}.mp4"))
    }

    #[must_use]
    pub fn scratch_path(&self, id: &str) -> PathBuf {
        self.root.join("scratch").join(format!("{id}.mp4"))
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
}
