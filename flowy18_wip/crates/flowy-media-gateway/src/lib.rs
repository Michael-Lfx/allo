//! Media gateway client.
//!
//! Login stays in `flowy-auth`. This crate builds the model-family request
//! bodies, classifies video errors, and sends JSON through the signed-in
//! blocking client. Routine tests use the pure builders and never call the
//! network.

mod chat;
mod image_body;
mod oss;
mod records;
mod retry;
mod speech;
mod transport;
mod video_body;

pub use chat::{
    CHAT_COMPLETIONS_PATH, ChatRequest, build_chat_body, chat_text,
};
pub use image_body::{ImageRequest, build_image_body, image_size_token};
pub use oss::{
    OSS_PRESIGN_PATH, PresignGrant, PresignRequest, build_presign_body,
    parse_presign, put_headers,
};
pub use records::{
    VideoTaskView, created_task_id, envelope_data, first_https_url, video_task,
};
pub use retry::{
    VIDEO_CREATE_MAX_ATTEMPTS, is_insufficient_credits, is_sensitive_content,
    retry_delay_secs,
};
pub use speech::{SPEECH_PATH, SpeechRequest, build_speech_body};
pub use transport::{
    GatewayError, GatewayResponse, delete_path, get_path,
    get_path_with_headers, post_json, post_json_with_headers, public_get,
};
pub use video_body::{
    VideoCaps, VideoImage, VideoRequest, build_video_body, fit_duration,
    fit_resolution, resolution_choices, video_caps,
};

/// `POST {LLM根}/images/generations`. The signed-in client root is the
/// business host, so the OpenAI-style prefix stays on the path. Speech uses
/// the same root. Video tasks stay on the business root.
pub const IMAGE_GENERATIONS_PATH: &str = "/v1/images/generations";
pub const VIDEO_TASKS_PATH: &str = "/video/generations/tasks";
