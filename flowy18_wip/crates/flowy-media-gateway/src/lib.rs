//! Media gateway client.
//!
//! Login stays in `flowy-auth`. This crate builds the model-family request
//! bodies, classifies video errors, and sends JSON through the signed-in
//! blocking client. Routine tests use the pure builders and never call the
//! network.

mod image_body;
mod retry;
mod transport;
mod video_body;

pub use image_body::{ImageRequest, build_image_body};
pub use retry::{
    VIDEO_CREATE_MAX_ATTEMPTS, is_sensitive_content, retry_delay_secs,
};
pub use transport::{GatewayError, GatewayResponse, post_json};
pub use video_body::{VideoImage, VideoRequest, build_video_body};

pub const IMAGE_GENERATIONS_PATH: &str = "/images/generations";
pub const VIDEO_TASKS_PATH: &str = "/video/generations/tasks";
