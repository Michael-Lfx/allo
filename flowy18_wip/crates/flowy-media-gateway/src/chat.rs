//! Signed-in chat completions for planning and vision steps.

use serde_json::{Value, json};

/// `POST {LLM根}/chat/completions`. The signed-in client root is the business
/// host, so the OpenAI-style prefix stays on the path.
pub const CHAT_COMPLETIONS_PATH: &str = "/v1/chat/completions";

#[derive(Debug, Clone)]
pub struct ChatRequest {
    pub model: String,
    pub system: String,
    pub user: String,
    pub temperature: f32,
    pub max_tokens: u32,
    pub image_data_urls: Vec<String>,
}

#[must_use]
pub fn build_chat_body(request: &ChatRequest) -> Value {
    let mut user_content = Vec::new();
    user_content.push(json!({
        "type": "text",
        "text": request.user,
    }));
    for url in &request.image_data_urls {
        user_content.push(json!({
            "type": "image_url",
            "image_url": { "url": url },
        }));
    }
    json!({
        "model": request.model,
        "temperature": request.temperature,
        "max_tokens": request.max_tokens,
        "thinking": { "type": "disabled" },
        "messages": [
            { "role": "system", "content": request.system },
            { "role": "user", "content": user_content },
        ],
    })
}

#[must_use]
pub fn chat_text(body: &Value) -> Option<String> {
    let payload = body.get("data").unwrap_or(body);
    let choices = payload.get("choices")?.as_array()?;
    let message = choices.first()?.get("message")?;
    if let Some(text) = message.get("content").and_then(Value::as_str) {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{ChatRequest, build_chat_body, chat_text};
    use serde_json::json;

    #[test]
    fn chat_body_keeps_vision_parts_and_disables_thinking() {
        let body = build_chat_body(&ChatRequest {
            model: "plan".into(),
            system: "sys".into(),
            user: "idea".into(),
            temperature: 0.4,
            max_tokens: 800,
            image_data_urls: vec!["data:image/png;base64,abc".into()],
        });
        assert_eq!(body["thinking"]["type"], "disabled");
        assert_eq!(body["messages"][1]["content"][1]["type"], "image_url");
    }

    #[test]
    fn chat_text_reads_raw_and_enveloped_choices() {
        let raw = json!({
            "choices": [{ "message": { "content": "  board  " } }]
        });
        let enveloped = json!({
            "code": 200,
            "data": { "choices": [{ "message": { "content": "shot" } }] }
        });
        assert_eq!(chat_text(&raw).as_deref(), Some("board"));
        assert_eq!(chat_text(&enveloped).as_deref(), Some("shot"));
    }
}
