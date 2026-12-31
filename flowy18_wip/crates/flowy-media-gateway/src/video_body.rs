//! Video task bodies for Seedance, MiniMax-H3, and Wan.
//!
//! Spoken audio follows the model family. Seedance writes `generate_audio`
//! only when the caller sets it. Wan defaults that flag on. MiniMax-H3 does
//! not accept either audio flag.

use serde_json::{Map, Value, json};

const APP: &str = "flowymes";

#[derive(Debug, Clone)]
pub struct VideoImage {
    pub url: String,
    pub role: String,
}

#[derive(Debug, Clone)]
pub struct VideoRequest {
    pub model: String,
    pub prompt: String,
    pub duration: Option<u32>,
    pub aspect_ratio: String,
    pub resolution: Option<String>,
    pub watermark: bool,
    pub generate_audio: Option<bool>,
    pub return_last_frame: Option<bool>,
    pub images: Vec<VideoImage>,
    pub audios: Vec<String>,
    pub videos: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoCaps {
    pub duration_min: u32,
    pub duration_max: u32,
    pub max_images: usize,
    pub max_audios: usize,
    pub max_videos: usize,
    pub first_last_excludes_reference: bool,
}

#[must_use]
pub fn video_caps(model: &str) -> VideoCaps {
    if is_minimax_h3(model) {
        VideoCaps {
            duration_min: 4,
            duration_max: 15,
            max_images: 4,
            max_audios: 3,
            max_videos: 1,
            first_last_excludes_reference: true,
        }
    } else if is_wan3(model) {
        VideoCaps {
            duration_min: 2,
            duration_max: 30,
            max_images: 4,
            max_audios: 3,
            max_videos: 1,
            first_last_excludes_reference: true,
        }
    } else {
        VideoCaps {
            duration_min: 5,
            duration_max: 15,
            max_images: 9,
            max_audios: 3,
            max_videos: 1,
            first_last_excludes_reference: true,
        }
    }
}

#[must_use]
pub fn fit_duration(model: &str, duration: u32) -> u32 {
    let caps = video_caps(model);
    duration.clamp(caps.duration_min, caps.duration_max)
}

#[must_use]
pub fn resolution_choices(model: &str) -> &'static [&'static str] {
    if is_minimax_h3(model) {
        &["768P", "2K"]
    } else if is_wan3(model) {
        &["480P", "720P", "1080P"]
    } else if is_seedance_limited(model) {
        &["480p", "720p"]
    } else {
        &["480p", "720p", "1080p"]
    }
}

#[must_use]
pub fn fit_resolution(model: &str, resolution: &str) -> String {
    if is_minimax_h3(model) {
        normalize_minimax(resolution).to_string()
    } else if is_wan3(model) {
        normalize_wan(resolution).to_string()
    } else {
        match fold(resolution).as_str() {
            "1080p" | "1080" | "2k" | "2160p" | "2160" | "4k" | "high" => {
                "1080p"
            }
            "480p" | "480" | "low" => "480p",
            _ => "720p",
        }
        .to_string()
    }
}

#[must_use]
pub fn build_video_body(request: &VideoRequest) -> Value {
    if is_minimax_h3(&request.model) {
        minimax_body(request)
    } else if is_wan3(&request.model) {
        wan_body(request)
    } else {
        seedance_body(request)
    }
}

fn seedance_body(request: &VideoRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("content".into(), Value::Array(content_items(request)));
    body.insert("ratio".into(), json!(request.aspect_ratio));
    body.insert("watermark".into(), json!(request.watermark));
    body.insert("app".into(), json!(APP));
    if let Some(duration) = request.duration {
        body.insert("duration".into(), json!(duration));
    }
    if let Some(resolution) = request
        .resolution
        .as_deref()
        .filter(|text| !text.is_empty())
    {
        body.insert("resolution".into(), json!(resolution));
    }
    if let Some(audio) = request.generate_audio {
        body.insert("generate_audio".into(), json!(audio));
    }
    if let Some(last_frame) = request.return_last_frame {
        body.insert("return_last_frame".into(), json!(last_frame));
    }
    Value::Object(body)
}

fn minimax_body(request: &VideoRequest) -> Value {
    let has_media = !request.images.is_empty()
        || !request.audios.is_empty()
        || !request.videos.is_empty();
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("content".into(), Value::Array(content_items(request)));
    body.insert(
        "resolution".into(),
        json!(normalize_minimax(
            request.resolution.as_deref().unwrap_or("768P")
        )),
    );
    body.insert(
        "duration".into(),
        json!(clamp(request.duration.unwrap_or(5), 4, 15)),
    );
    body.insert("ratio".into(), json!(ratio(request, has_media)));
    body.insert("app".into(), json!(APP));
    if request.watermark {
        body.insert("aigc_watermark".into(), json!(true));
    }
    Value::Object(body)
}

fn wan_body(request: &VideoRequest) -> Value {
    let frame_mode = request
        .images
        .iter()
        .any(|image| is_frame_role(&image.role));
    let mut media = Vec::new();
    for image in &request.images {
        let frame = is_frame_role(&image.role);
        if frame_mode && !frame {
            continue;
        }
        if !frame_mode && frame {
            continue;
        }
        media.push(json!({
            "type": wan_media_type(&image.role),
            "url": image.url
        }));
    }
    if !frame_mode {
        for url in request.videos.iter().take(1) {
            media.push(json!({ "type": "reference_video", "url": url }));
        }
        for url in request.audios.iter().take(3) {
            media.push(json!({ "type": "reference_audio", "url": url }));
        }
    }
    let has_media = !media.is_empty();
    let mut input = Map::new();
    input.insert("prompt".into(), json!(request.prompt));
    if has_media {
        input.insert("media".into(), Value::Array(media));
    }
    let mut parameters = Map::new();
    parameters.insert(
        "resolution".into(),
        json!(normalize_wan(
            request.resolution.as_deref().unwrap_or("720P")
        )),
    );
    parameters.insert("ratio".into(), json!(ratio(request, has_media)));
    parameters.insert(
        "duration".into(),
        json!(clamp(request.duration.unwrap_or(5), 2, 30)),
    );
    parameters.insert(
        "audio".into(),
        json!(request.generate_audio.unwrap_or(true)),
    );
    parameters.insert("watermark".into(), json!(request.watermark));
    json!({
        "model": request.model,
        "input": input,
        "parameters": parameters,
        "app": APP
    })
}

fn content_items(request: &VideoRequest) -> Vec<Value> {
    let mut content = vec![json!({ "type": "text", "text": request.prompt })];
    for image in &request.images {
        let role = if image.role.trim().is_empty() {
            "reference_image"
        } else {
            image.role.as_str()
        };
        content.push(json!({
            "type": "image_url",
            "image_url": { "url": image.url },
            "role": role
        }));
    }
    for url in request.videos.iter().take(1) {
        content.push(json!({
            "type": "video_url",
            "video_url": { "url": url },
            "role": "reference_video"
        }));
    }
    for url in request.audios.iter().take(3) {
        content.push(json!({
            "type": "audio_url",
            "audio_url": { "url": url },
            "role": "reference_audio"
        }));
    }
    content
}

fn is_frame_role(role: &str) -> bool {
    matches!(
        role.trim().to_ascii_lowercase().as_str(),
        "" | "first_frame" | "last_frame"
    )
}

fn ratio(request: &VideoRequest, has_media: bool) -> String {
    if has_media {
        return String::from("adaptive");
    }
    let ratio = request.aspect_ratio.trim();
    if ratio.is_empty()
        || ratio.eq_ignore_ascii_case("adaptive")
        || ratio.eq_ignore_ascii_case("auto")
    {
        String::from("16:9")
    } else {
        ratio.to_string()
    }
}

fn normalize_minimax(resolution: &str) -> &'static str {
    match fold(resolution).as_str() {
        "2k" | "1080p" | "1080" | "2160p" | "4k" | "high" => "2K",
        _ => "768P",
    }
}

fn normalize_wan(resolution: &str) -> &'static str {
    match fold(resolution).as_str() {
        "1080p" | "1080" | "2k" | "2160p" | "2160" | "4k" | "high" => "1080P",
        "480p" | "480" | "low" => "480P",
        _ => "720P",
    }
}

fn fold(resolution: &str) -> String {
    resolution
        .trim()
        .to_ascii_lowercase()
        .replace(['_', ' '], "")
}

fn clamp(duration: u32, min: u32, max: u32) -> u32 {
    duration.clamp(min, max)
}

fn wan_media_type(role: &str) -> &'static str {
    match role.trim().to_ascii_lowercase().as_str() {
        "last_frame" => "last_frame",
        "reference_image" => "reference_image",
        _ => "first_frame",
    }
}

fn is_minimax_h3(model: &str) -> bool {
    let blob = fold_model(model);
    blob.contains("minimax-h3")
        || blob.contains("minimaxh3")
        || (blob.contains("minimax") && blob.contains("h3"))
}

fn is_wan3(model: &str) -> bool {
    let blob = fold_model(model);
    blob.contains("wan3") || blob.contains("wan-3-0")
}

fn is_seedance_limited(model: &str) -> bool {
    let blob = fold_model(model);
    blob.contains("seedance")
        && (blob.contains("fast") || blob.contains("mini"))
}

fn fold_model(model: &str) -> String {
    model
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '.', ' ', '/'], "-")
}

#[cfg(test)]
mod tests {
    use super::{fit_duration, fit_resolution, resolution_choices};

    #[test]
    fn duration_and_resolution_follow_the_model_family() {
        assert_eq!(fit_duration("minimax-h3", 1), 4);
        assert_eq!(fit_duration("minimax-h3", 20), 15);
        assert_eq!(fit_duration("wan-3-0", 1), 2);
        assert_eq!(fit_duration("seedance", 20), 15);
        assert_eq!(fit_duration("seedance", 2), 5);
        assert_eq!(fit_resolution("wan-3-0", "1080p"), "1080P");
        assert_eq!(fit_resolution("seedance", "4k"), "1080p");
        assert_eq!(fit_resolution("minimax-h3", "720p"), "768P");
        assert_eq!(fit_resolution("minimax-h3", "1080p"), "2K");
        assert_eq!(resolution_choices("wan-3-0"), ["480P", "720P", "1080P"]);
        assert_eq!(resolution_choices("seedance-2-0-fast"), ["480p", "720p"]);
    }
}
