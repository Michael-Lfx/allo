//! Parse Flowy media envelopes without logging the body.
//!
//! Video tasks use the business envelope `{ code, data }`. Image generation
//! on HTTP 200 is the upstream JSON itself.

use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoTaskView {
    pub id: i64,
    pub status: i32,
    pub video_url: Option<String>,
    pub last_frame_url: Option<String>,
    pub credits_consumed: Option<i64>,
}

impl VideoTaskView {
    #[must_use]
    pub const fn terminal(&self) -> bool {
        matches!(self.status, 3..=6)
    }

    #[must_use]
    pub const fn succeeded(&self) -> bool {
        self.status == 4
    }
}

pub fn envelope_data(bytes: &[u8]) -> Result<Value, &'static str> {
    let value: Value = serde_json::from_slice(bytes).map_err(|_| "envelope")?;
    let code = value.get("code").and_then(Value::as_i64).unwrap_or(0);
    if code == 401 {
        return Err("auth");
    }
    if code != 200 {
        return Err("rejected");
    }
    Ok(value.get("data").cloned().unwrap_or(Value::Null))
}

#[must_use]
pub fn created_task_id(data: &Value) -> Option<i64> {
    data.get("id").and_then(Value::as_i64).filter(|id| *id > 0)
}

#[must_use]
pub fn video_task(data: &Value) -> Option<VideoTaskView> {
    let id = data.get("id").and_then(Value::as_i64)?;
    let status = i32::try_from(data.get("status").and_then(Value::as_i64)?)
        .unwrap_or(i32::MAX);
    Some(VideoTaskView {
        id,
        status,
        video_url: data.get("result").and_then(video_url),
        last_frame_url: data.get("result").and_then(last_frame_url),
        credits_consumed: data.get("credits_consumed").and_then(Value::as_i64),
    })
}

#[must_use]
pub fn first_https_url(value: &Value) -> Option<String> {
    for key in ["url", "image_url", "video_url"] {
        if let Some(url) = https_string(value.get(key)) {
            return Some(url);
        }
    }
    for key in ["data", "images", "results"] {
        if let Some(url) = value
            .get(key)
            .and_then(Value::as_array)
            .and_then(|items| items.iter().find_map(first_https_url))
        {
            return Some(url);
        }
    }
    for key in ["output", "content"] {
        if let Some(nested) = value.get(key)
            && let Some(url) = first_https_url(nested)
        {
            return Some(url);
        }
    }
    None
}

fn last_frame_url(result: &Value) -> Option<String> {
    let content = result.get("content").unwrap_or(result);
    https_string(content.get("last_frame_url"))
}

fn video_url(result: &Value) -> Option<String> {
    let content = result.get("content").unwrap_or(result);
    for key in ["video_url", "url"] {
        if let Some(url) = https_string(content.get(key)) {
            return Some(url);
        }
    }
    None
}

fn https_string(value: Option<&Value>) -> Option<String> {
    let text = value?.as_str()?.trim();
    if text.starts_with("https://") && !text.chars().any(char::is_control) {
        Some(text.to_string())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_video_envelope_keeps_the_task_and_the_url() {
        let bytes = br#"{"code":200,"data":{"id":42,"status":4,"result":{"content":{"video_url":"https://cdn.example/a.mp4"}}}}"#;
        let data = envelope_data(bytes).expect("data");
        let task = video_task(&data).expect("task");
        assert_eq!(task.id, 42);
        assert!(task.succeeded());
        assert_eq!(
            task.video_url.as_deref(),
            Some("https://cdn.example/a.mp4")
        );
    }

    #[test]
    fn an_image_body_uses_the_first_https_result() {
        let body = json!({
            "output": { "results": [{ "url": "https://cdn.example/a.png" }] }
        });
        assert_eq!(
            first_https_url(&body).as_deref(),
            Some("https://cdn.example/a.png")
        );
    }
}
