//! Video task bodies for Seedance, `MiniMax`, and Wan.
//!
//! Watermark defaults off. Spoken dialogue is not requested here; the
//! production prompt check lives with the plan preflight.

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
    pub images: Vec<VideoImage>,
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
    Value::Object(body)
}

fn minimax_body(request: &VideoRequest) -> Value {
    let has_media = !request.images.is_empty();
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
    let mut media = Vec::new();
    for image in &request.images {
        media.push(json!({
            "type": wan_media_type(&image.role),
            "url": image.url
        }));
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
    content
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

fn fold_model(model: &str) -> String {
    model
        .trim()
        .to_ascii_lowercase()
        .replace(['_', '.', ' ', '/'], "-")
}
