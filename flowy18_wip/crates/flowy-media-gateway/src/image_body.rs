//! Image generation bodies.
//!
//! Seedream uses a top-level prompt. Z-Image uses a `DashScope` message and
//! rejects image parts. Watermark stays off.

use serde_json::{Map, Value, json};

const ZIMAGE_MAX_CHARS: usize = 800;
const SEEDREAM_MAX_CHARS: usize = 2400;

#[derive(Debug, Clone)]
pub struct ImageRequest {
    pub model: String,
    pub prompt: String,
    pub image_urls: Vec<String>,
    /// `1K`, `2K`, or `4K`. Empty uses the Seedream default `2K`.
    pub size: String,
    pub extra: Value,
}

#[must_use]
pub fn build_image_body(request: &ImageRequest) -> Value {
    if let Some(shaped) = shaped_extra(request) {
        return shaped;
    }
    if openai_style(&request.model) {
        openai_body(request)
    } else {
        dashscope_body(request)
    }
}

fn shaped_extra(request: &ImageRequest) -> Option<Value> {
    let extra = request.extra.as_object()?;
    let shaped = extra.contains_key("input")
        || extra
            .get("prompt")
            .and_then(Value::as_str)
            .is_some_and(|text| !text.trim().is_empty());
    if !shaped {
        return None;
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    for (key, value) in extra {
        body.insert(key.clone(), value.clone());
    }
    if openai_style(&request.model) && !body.contains_key("prompt") {
        body.insert(
            "prompt".into(),
            json!(truncate(request.prompt.trim(), SEEDREAM_MAX_CHARS)),
        );
    }
    Some(Value::Object(body))
}

fn openai_body(request: &ImageRequest) -> Value {
    let mut text = request.prompt.trim().to_string();
    if !request.image_urls.is_empty() && !mentions_identity(&text) {
        text.push_str(
            " Keep the same character identity, face, outfit, and style.",
        );
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert("prompt".into(), json!(truncate(&text, SEEDREAM_MAX_CHARS)));
    if !request.image_urls.is_empty() {
        body.insert("image".into(), json!(request.image_urls));
    }
    body.insert("response_format".into(), json!("url"));
    body.insert("watermark".into(), json!(false));
    body.insert("size".into(), json!(image_size_token(&request.size)));
    if seedream_allows_sequential(&request.model) {
        body.insert("sequential_image_generation".into(), json!("disabled"));
    }
    copy_extra(&mut body, &request.extra, &request.model);
    Value::Object(body)
}

fn dashscope_body(request: &ImageRequest) -> Value {
    let mut text = request.prompt.trim().to_string();
    let embed =
        !request.image_urls.is_empty() && supports_image_ref(&request.model);
    if !request.image_urls.is_empty() && !embed && !mentions_identity(&text) {
        text.push_str(
            " Keep the same character identity, face, outfit, and style.",
        );
    }
    let text = truncate(&text, ZIMAGE_MAX_CHARS);
    let content = if embed {
        let mut parts = Vec::new();
        for url in &request.image_urls {
            parts.push(json!({ "image": url }));
        }
        parts.push(json!({ "text": text }));
        Value::Array(parts)
    } else {
        json!([{ "text": text }])
    };
    let mut body = Map::new();
    body.insert("model".into(), json!(request.model));
    body.insert(
        "input".into(),
        json!({
            "messages": [{ "role": "user", "content": content }]
        }),
    );
    copy_extra(&mut body, &request.extra, &request.model);
    if !body.contains_key("parameters") {
        body.insert(
            "parameters".into(),
            json!({
                "prompt_extend": false,
                "watermark": false,
                "size": "1280*720"
            }),
        );
    }
    Value::Object(body)
}

fn copy_extra(body: &mut Map<String, Value>, extra: &Value, model: &str) {
    let Some(extra) = extra.as_object() else {
        return;
    };
    for (key, value) in extra {
        if matches!(
            key.as_str(),
            "model" | "input" | "prompt" | "image_url" | "image_urls"
        ) {
            continue;
        }
        if key == "sequential_image_generation"
            && !seedream_allows_sequential(model)
        {
            continue;
        }
        body.entry(key.clone()).or_insert_with(|| value.clone());
    }
}

#[must_use]
pub fn image_size_token(size: &str) -> &'static str {
    match size.trim().to_ascii_lowercase().as_str() {
        "1k" | "1024" => "1K",
        "4k" | "4096" => "4K",
        _ => "2K",
    }
}

fn openai_style(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    model.contains("seedream")
        || model.contains("gpt-image")
        || model.contains("dall-e")
        || model.contains("dalle")
}

fn seedream_allows_sequential(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    if !model.contains("seedream") {
        return false;
    }
    // 4.0 / 4.5 and 5.0 Lite accept this field. 5.0 Flash, 5.0 Pro, and 5.5
    // reject it even when the value is `"disabled"`.
    if model.contains("lite") {
        return true;
    }
    let fifth = model.contains("5-0")
        || model.contains("5.0")
        || model.contains("5_0")
        || model.contains("5-5")
        || model.contains("5.5")
        || model.contains("5_5");
    !fifth
}

fn supports_image_ref(model: &str) -> bool {
    let model = model.to_ascii_lowercase();
    !(model.contains("z-image") || model.contains("zimage"))
}

fn mentions_identity(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("same character")
        || lower.contains("consistent")
        || lower.contains("continuity")
}

fn truncate(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        text.chars().take(max_chars).collect()
    }
}
