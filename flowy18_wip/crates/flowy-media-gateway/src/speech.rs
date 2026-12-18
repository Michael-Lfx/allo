//! TTS body for `POST /v1/audio/speech`.
//!
//! The response is audio bytes, not a Flowy envelope.

use serde_json::{Value, json};

pub const SPEECH_PATH: &str = "/v1/audio/speech";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechRequest {
    pub model: String,
    pub input: String,
    pub voice: String,
    pub language: String,
}

#[must_use]
pub fn build_speech_body(request: &SpeechRequest) -> Value {
    let voice = if request.voice.trim().is_empty() {
        "Cherry"
    } else {
        request.voice.trim()
    };
    let language = if request.language.trim().is_empty() {
        "Chinese"
    } else {
        request.language.trim()
    };
    json!({
        "model": request.model,
        "input": request.input,
        "voice": voice,
        "response_format": "wav",
        "language_type": language
    })
}
