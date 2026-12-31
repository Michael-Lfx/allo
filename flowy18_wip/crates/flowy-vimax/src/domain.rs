//! Workflow kinds and session create input.

use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowKind {
    #[default]
    Idea2Video,
    Script2Video,
    Novel2Video,
}

impl WorkflowKind {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "script" | "script2video" | "script_to_video" => Self::Script2Video,
            "novel" | "novel2video" | "novel_to_video" => Self::Novel2Video,
            _ => Self::Idea2Video,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idea2Video => "idea2video",
            Self::Script2Video => "script2video",
            Self::Novel2Video => "novel2video",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateSession {
    pub workflow: WorkflowKind,
    pub title: String,
    pub idea: String,
    pub script: String,
    pub novel_text: String,
    pub user_requirement: String,
    pub style: String,
    pub aspect_ratio: String,
    pub llm_model: String,
    pub image_model: String,
    pub video_model: String,
    pub resolution: String,
    pub render_mode: String,
    pub auto_plan: bool,
    #[serde(default)]
    pub vertical_skill_ids: Vec<String>,
    #[serde(default)]
    pub target_duration_secs: Option<u32>,
    #[serde(default)]
    pub fps: u32,
}
