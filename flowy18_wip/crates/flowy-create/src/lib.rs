//! Creation studio surface.
//!
//! This crate draws the shelf, the project home, and the four episode steps.
//! It does not call the network and it does not start ffmpeg.

mod decode;
mod desk;
mod model;

pub use decode::{decode_image, decode_preview};
pub use desk::{STUDIO_MODEL_MENU, StudioDesk};
pub use model::{
    AccountStrip, AssetCard, EpisodeCard, FilmCard, ModelChoice, ProjectCard,
    SegmentCard, ShotBind, SnapshotCard, StudioAction, StudioLabels,
    StudioPlace, StudioSnapshot, StudioStep, StylingCard, TakeCard, TaskCard,
};
