//! Shot packet: director-facing source of truth for one clip.

use serde::{Deserialize, Serialize};

pub const PACKET_FILENAME: &str = "shot_packet.json";
pub const FINAL_VIDEO_FILENAME: &str = "final_video.mp4";
pub const COVER_FILENAME: &str = "cover.jpg";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum RenderMode {
    #[default]
    Continuous,
    ShotReview,
}

impl RenderMode {
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "shot_review" | "review" => Self::ShotReview,
            _ => Self::Continuous,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Continuous => "continuous",
            Self::ShotReview => "shot_review",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotReviewDecision {
    Approve,
    SwitchToContinuous,
    Stop,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ShotRef {
    pub id: String,
    pub path: String,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ShotTake {
    pub id: String,
    pub video_path: String,
    pub image_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShotPacket {
    pub idx: i32,
    pub title: String,
    pub visual_desc: String,
    pub prompt: String,
    pub duration_secs: u32,
    pub status: String,
    pub image_path: String,
    pub video_path: String,
    pub refs: Vec<ShotRef>,
    pub takes: Vec<ShotTake>,
    pub current_take: String,
    pub credits: i64,
    #[serde(default)]
    pub cam_idx: i32,
    #[serde(default)]
    pub audio_desc: String,
}

impl ShotPacket {
    #[must_use]
    pub fn new(idx: i32, title: String, visual_desc: String) -> Self {
        Self {
            idx,
            title,
            prompt: visual_desc.clone(),
            visual_desc,
            duration_secs: 8,
            status: "planned".into(),
            image_path: String::new(),
            video_path: String::new(),
            refs: Vec::new(),
            takes: Vec::new(),
            current_take: String::new(),
            credits: 0,
            cam_idx: 0,
            audio_desc: String::new(),
        }
    }

    pub fn select_take(&mut self, take_id: &str) -> bool {
        let Some(take) = self.takes.iter().find(|take| take.id == take_id)
        else {
            return false;
        };
        self.current_take.clone_from(&take.id);
        self.video_path.clone_from(&take.video_path);
        self.image_path.clone_from(&take.image_path);
        true
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ShotPacketPatch {
    pub prompt: Option<String>,
    pub visual_desc: Option<String>,
    pub duration_secs: Option<u32>,
}
