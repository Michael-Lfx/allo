//! Video generation surface.
//!
//! Home composer, clip result, short-drama workspace, shot canvas, and TV.
//! This crate does not call the network.

mod decode;
mod desk;
mod look_covers;
mod looks;
mod model;

pub use decode::{decode_image, decode_preview};
pub use desk::VideoDesk;
pub use look_covers::look_cover_bytes;
pub use looks::{LOOK_PRESETS, look_label, look_prompt};
pub use model::{
    AgentLine, CampaignCard, ClipView, DramaWorkflow, HomeTab, HubSkillCard,
    RecentCard, ShotCard, SkillCard, TvCard, TvChannel, VideoAction,
    VideoLabels, VideoMode, VideoPlace, VideoSnapshot, WorkspaceView,
};
