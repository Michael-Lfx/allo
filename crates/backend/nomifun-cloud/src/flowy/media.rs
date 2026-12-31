//! Flowy image generation (sync) and Seedance video task (async) APIs.

use std::sync::Arc;
use std::time::Duration;

use reqwest::Method;

use serde_json::{Map, Value, json};
use tracing::debug;

use crate::error::ServerClientError;
use crate::flowy::media_types::{
    CreateVideoTaskResponse, ImageGenerationRequest, VIDEO_TASK_STATUS_CANCELLED,
    VIDEO_TASK_STATUS_EXPIRED, VIDEO_TASK_STATUS_FAILED, VideoContentImage, VideoCreateParams,
    VideoTaskRecord,
};
use crate::flowy::response::FlowyEnvelope;
use crate::session::ServerSession;
use crate::transport::HttpTransport;

use super::FlowyApiClient;

const DEFAULT_VIDEO_POLL_INTERVAL_SECS: u64 = 5;
const DEFAULT_VIDEO_POLL_TIMEOUT_SECS: u64 = 1200; // 20 minutes for video generation
const VIDEO_CREATE_MAX_ATTEMPTS: u32 = 4;

/// True when the upstream rejected the prompt/input for content safety.
///
/// These are **not** transient: retrying the same payload cannot pass, and the
/// caller should fall through to the next strategy (sanitized rewrite, weaker
/// fallback, or an explicit failure) instead of burning bounded backoff attempts.
fn is_video_sensitive_content_err(err: &ServerClientError) -> bool {
    let lower = match err {
        ServerClientError::Api { msg, .. }
        | ServerClientError::Http(msg)
        | ServerClientError::Server { body: msg, .. }
        | ServerClientError::InvalidResponse(msg) => msg.to_ascii_lowercase(),
        _ => return false,
    };
    lower.contains("sensitivecontent")
        || lower.contains("inputtextsensitive")
        || lower.contains("sensitive content")
        || lower.contains("inappropriate content")
        || lower.contains("datainspectionfailed")
        || lower.contains("内容安全")
        || lower.contains("敏感内容")
        || lower.contains("不当内容")
}

fn is_retryable_video_upstream_err(err: &ServerClientError) -> bool {
    // Content-safety rejections (often wrapped as gateway 502 by Flowy) must never
    // retry the identical payload — e.g. `InputTextSensitiveContentDetected`.
    if is_video_sensitive_content_err(err) {
        return false;
    }
    match err {
        ServerClientError::Api { code, msg } => {
            matches!(*code, 429 | 500 | 502 | 503 | 504)
                || msg.to_ascii_lowercase().contains("temporarily unavailable")
        }
        ServerClientError::Http(msg) => {
            let lower = msg.to_ascii_lowercase();
            lower.contains("502")
                || lower.contains("503")
                || lower.contains("504")
                || lower.contains("timeout")
                || lower.contains("temporarily unavailable")
        }
        ServerClientError::InvalidResponse(msg) => {
            let lower = msg.to_ascii_lowercase();
            // Empty/non-JSON bodies are often transient gateway faults on large payloads.
            lower.contains("<empty body>")
                || lower.contains("expected value at line 1 column 1")
                || (lower.contains("not valid flowy json envelope")
                    && (lower.contains("http 502")
                        || lower.contains("http 503")
                        || lower.contains("http 504")
                        || lower.contains("http 413")))
        }
        _ => false,
    }
}

pub type VideoTaskProgressFn = Box<dyn FnMut(&VideoTaskRecord, u64) + Send>;

/// Max prompt length for Flowy AIPC image models (Z-Image Turbo docs: ≤800).
const FLOWY_IMAGE_TEXT_MAX_CHARS: usize = 800;
/// Seedream / OpenAI-style image models allow longer prompts than Z-Image.
const OPENAI_STYLE_IMAGE_TEXT_MAX_CHARS: usize = 2400;

/// Build image-generation body for the Flowy `/images/generations` proxy.
///
/// Flowy forwards JSON as-is; body shape must match the **upstream channel**:
/// - **DashScope multimodal** (Z-Image / wanx-class): `input.messages[0].content`
/// - **OpenAI / Seedream** (Volcengine Ark style): top-level `prompt` (+ optional `image`)
///
/// Sending DashScope `input.messages` to Seedream yields
/// `MissingParameter: missing prompt` (upstream 400).
pub fn build_flowy_image_body(req: &ImageGenerationRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));

    // Caller-supplied `extra.input` or `extra.prompt` wins (already-shaped payloads).
    let extra_obj = req.extra.as_object();
    let has_shaped_input = extra_obj.and_then(|o| o.get("input")).is_some();
    let has_shaped_prompt = extra_obj
        .and_then(|o| o.get("prompt"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());

    if has_shaped_input || has_shaped_prompt {
        if let Value::Object(extra) = &req.extra {
            for (k, v) in extra {
                if seedream_rejects_group_field(&req.model, k) {
                    continue;
                }
                body.insert(k.clone(), v.clone());
            }
        }
        // Ensure required OpenAI-style `prompt` is present when only `input` was shaped
        // for DashScope — callers that set both are left alone.
        if uses_openai_style_image_body(&req.model) && !body.contains_key("prompt") {
            let text = truncate_chars(req.prompt.trim(), OPENAI_STYLE_IMAGE_TEXT_MAX_CHARS);
            body.insert("prompt".into(), json!(text));
        }
        return Value::Object(body);
    }

    if uses_openai_style_image_body(&req.model) {
        return build_openai_style_image_body(req);
    }

    build_dashscope_multimodal_image_body(req)
}

/// Seedream / GPT-Image / DALL·E expect OpenAI Images API fields.
fn uses_openai_style_image_body(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    m.contains("seedream")
        || m.contains("gpt-image")
        || m.contains("dall-e")
        || m.contains("dalle")
}

/// Whether Volcengine Seedream accepts `sequential_image_generation`.
///
/// ModelArk supports this field on Seedream 4.0 / 4.5 / 5.0-lite only.
/// Seedream 5.0 Flash, 5.0 Pro, and 5.5 reject the field entirely, including
/// `"disabled"`. The same models also reject `sequential_image_generation_options`,
/// `stream`, and `tools`.
fn seedream_supports_sequential_image_generation(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    if !m.contains("seedream") {
        return false;
    }
    let is_flash = m.contains("flash");
    let is_pro = m.contains("pro");
    let is_v55 = m.contains("5-5") || m.contains("5.5") || m.contains("5_5");
    !(is_flash || is_pro || is_v55)
}

/// Group-mode / stream / web-search fields that Flash, Pro, and 5.5 reject.
fn seedream_rejects_group_field(model: &str, key: &str) -> bool {
    if seedream_supports_sequential_image_generation(model) {
        return false;
    }
    if !model.to_ascii_lowercase().contains("seedream") {
        return false;
    }
    matches!(
        key,
        "sequential_image_generation"
            | "sequential_image_generation_options"
            | "stream"
            | "tools"
    )
}

fn build_openai_style_image_body(req: &ImageGenerationRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));

    let mut text = req.prompt.trim().to_string();
    let ref_urls = req.reference_urls();
    if !ref_urls.is_empty()
        && !text.to_ascii_lowercase().contains("same character")
        && !text.to_ascii_lowercase().contains("consistent")
        && !text.to_ascii_lowercase().contains("continuity")
    {
        text.push_str(" Keep the same character identity, face, outfit, and style.");
    }
    let text = truncate_chars(&text, OPENAI_STYLE_IMAGE_TEXT_MAX_CHARS);
    body.insert("prompt".into(), json!(text));

    // Seedream accepts `image` as string or string[]; pass all refs as an array.
    if !ref_urls.is_empty() {
        body.insert("image".into(), json!(ref_urls));
    }

    body.insert("response_format".into(), json!("url"));
    body.insert("watermark".into(), json!(false));
    // Resolution tier — works across Seedream 4.x/5.x (incl. lite); avoid `*` DashScope sizes.
    body.insert("size".into(), json!("2K"));
    // Omit on Seedream 5.0 Flash / Pro / 5.5 — upstream rejects the parameter entirely.
    if seedream_supports_sequential_image_generation(&req.model) {
        body.insert("sequential_image_generation".into(), json!("disabled"));
    }

    if let Value::Object(extra) = &req.extra {
        for (k, v) in extra {
            if k == "model" || k == "input" || k == "prompt" || k == "image_url" || k == "image_urls"
            {
                continue;
            }
            // Flash / Pro / 5.5 reject these even when callers put them in `extra`.
            if seedream_rejects_group_field(&req.model, k) {
                continue;
            }
            body.insert(k.clone(), v.clone());
        }
    }

    Value::Object(body)
}

fn build_dashscope_multimodal_image_body(req: &ImageGenerationRequest) -> Value {
    let mut body = Map::new();
    body.insert("model".into(), json!(req.model));

    let mut text = req.prompt.trim().to_string();
    let ref_urls = req.reference_urls();
    let embed_ref = !ref_urls.is_empty() && model_supports_image_ref(&req.model);

    if !ref_urls.is_empty()
        && !embed_ref
        && !text.to_ascii_lowercase().contains("same character")
        && !text.to_ascii_lowercase().contains("consistent")
        && !text.to_ascii_lowercase().contains("continuity")
    {
        text.push_str(" Keep the same character identity, face, outfit, and style.");
    }
    let text = truncate_chars(&text, FLOWY_IMAGE_TEXT_MAX_CHARS);

    let content = if embed_ref {
        let mut parts = Vec::with_capacity(ref_urls.len() + 1);
        for url in &ref_urls {
            parts.push(json!({ "image": url }));
        }
        parts.push(json!({ "text": text }));
        Value::Array(parts)
    } else {
        json!([{ "text": text }])
    };

    body.insert(
        "input".into(),
        json!({
            "messages": [{
                "role": "user",
                "content": content
            }]
        }),
    );

    if let Value::Object(extra) = &req.extra {
        for (k, v) in extra {
            if k == "model" || k == "input" || k == "prompt" || k == "image_url" || k == "image_urls"
            {
                continue;
            }
            body.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }

    if !body.contains_key("parameters") {
        // Landscape default matches ViMax portrait prompts (16:9 wide canvas).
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

fn model_supports_image_ref(model: &str) -> bool {
    let m = model.to_ascii_lowercase();
    // Z-Image Turbo rejects image parts in content (exactly one text object).
    !(m.contains("z-image") || m.contains("zimage"))
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    s.chars().take(max).collect()
}

impl FlowyApiClient {
    /// `POST {LLM根}/images/generations` — upstream JSON passthrough on success.
    pub async fn images_generations(
        &self,
        session: &ServerSession,
        body: Value,
    ) -> Result<Value, ServerClientError> {
        self.post_upstream_json(&self.llm_transport, "/images/generations", session, body)
            .await
    }

    /// `POST {LLM根}/images/edits` — image-to-image / edit proxy.
    pub async fn images_edits(
        &self,
        session: &ServerSession,
        body: Value,
    ) -> Result<Value, ServerClientError> {
        self.post_upstream_json(&self.llm_transport, "/images/edits", session, body)
            .await
    }

    /// Flowy image generation — body shape depends on model family
    /// (see [`build_flowy_image_body`]). Flowy proxies JSON as-is.
    pub async fn generate_image(
        &self,
        session: &ServerSession,
        req: &ImageGenerationRequest,
    ) -> Result<Value, ServerClientError> {
        let body = build_flowy_image_body(req);
        self.post_upstream_json(&self.llm_transport, "/images/generations", session, body)
            .await
    }

    /// `POST {LLM根}/audio/speech` — non-streaming TTS (`category=8` models).
    pub async fn speech_synthesis(
        &self,
        session: &ServerSession,
        model: &str,
        input: &str,
        voice: Option<&str>,
        response_format: &str,
        language_type: &str,
        instructions: Option<&str>,
    ) -> Result<(Vec<u8>, String), ServerClientError> {
        let voice = voice
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Cherry");
        let format = response_format
            .trim()
            .is_empty()
            .then_some("wav")
            .unwrap_or(response_format);
        let language_type = language_type
            .trim()
            .is_empty()
            .then_some("Chinese")
            .unwrap_or(language_type);
        let mut body = json!({
            "model": model,
            "input": input,
            "voice": voice,
            "response_format": format,
            "language_type": language_type,
        });
        if let Some(instructions) = instructions
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            body["instructions"] = json!(instructions);
            body["optimize_instructions"] = json!(true);
        }
        let resp = self
            .llm_transport
            .post_json("/audio/speech", Some(session), body)
            .await?;
        let status = resp.status().as_u16();
        let mime_hint = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(';').next().unwrap_or(v).trim().to_ascii_lowercase());
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| ServerClientError::Http(e.to_string()))?;
        if !(200..300).contains(&status) {
            let text = String::from_utf8_lossy(&bytes);
            if let Ok(env) = FlowyEnvelope::parse_body(&text) {
                return Err(ServerClientError::Api {
                    code: env.code,
                    msg: env.msg,
                });
            }
            return Err(ServerClientError::Http(format!("HTTP {status}: {text}")));
        }
        decode_speech_response_bytes(&bytes, mime_hint.as_deref(), format)
    }

    /// `POST {业务根}/video/generations/tasks`
    pub async fn create_video_task(
        &self,
        session: &ServerSession,
        body: Value,
    ) -> Result<CreateVideoTaskResponse, ServerClientError> {
        self.post_data("/video/generations/tasks", Some(session), &body)
            .await
    }

    /// Create a video task with bounded retries for transient upstream faults (502/503/etc.).
    pub async fn create_video_task_with_retry(
        &self,
        session: &ServerSession,
        body: Value,
    ) -> Result<CreateVideoTaskResponse, ServerClientError> {
        let mut last_err = None;
        for attempt in 0..VIDEO_CREATE_MAX_ATTEMPTS {
            match self.create_video_task(session, body.clone()).await {
                Ok(created) => return Ok(created),
                Err(err) => {
                    let retryable = is_retryable_video_upstream_err(&err);
                    tracing::warn!(
                        attempt = attempt + 1,
                        retryable,
                        error = %err,
                        "video task create failed"
                    );
                    last_err = Some(err);
                    if !retryable || attempt + 1 >= VIDEO_CREATE_MAX_ATTEMPTS {
                        break;
                    }
                    tokio::time::sleep(Duration::from_secs(2_u64.pow(attempt))).await;
                }
            }
        }
        Err(last_err.unwrap_or_else(|| {
            ServerClientError::InvalidResponse("video task create failed without error".into())
        }))
    }

    /// `GET {业务根}/video/generations/tasks/:id`
    pub async fn get_video_task(
        &self,
        session: &ServerSession,
        local_id: i64,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        let path = format!("/video/generations/tasks/{local_id}");
        self.get_data(&path, Some(session)).await
    }

    /// `DELETE {业务根}/video/generations/tasks/:id` — cancel an in-flight video task.
    pub async fn cancel_video_task(
        &self,
        session: &ServerSession,
        local_id: i64,
    ) -> Result<(), ServerClientError> {
        let path = format!("/video/generations/tasks/{local_id}");
        let resp = self
            .transport
            .request(Method::DELETE, &path, Some(session), None)
            .await?;
        let status = resp.status().as_u16();
        if status == 200 {
            return Ok(());
        }
        let text = resp
            .text()
            .await
            .map_err(|e| ServerClientError::Http(e.to_string()))?;
        if let Ok(env) = FlowyEnvelope::parse_body(&text) {
            return Err(ServerClientError::Api {
                code: env.code,
                msg: env.msg,
            });
        }
        Err(ServerClientError::Http(format!("HTTP {status}: {text}")))
    }

    /// Poll until the video task reaches a terminal status.
    pub async fn poll_video_task(
        &self,
        session: &ServerSession,
        local_id: i64,
        poll_interval_secs: u64,
        timeout_secs: u64,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        self.poll_video_task_with_progress(
            session,
            local_id,
            poll_interval_secs,
            timeout_secs,
            None,
            None,
        )
        .await
    }

    /// Poll with optional user-visible progress (e.g. gateway status).
    pub async fn poll_video_task_with_progress(
        &self,
        session: &ServerSession,
        local_id: i64,
        poll_interval_secs: u64,
        timeout_secs: u64,
        mut on_progress: Option<VideoTaskProgressFn>,
        should_cancel: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        let interval = Duration::from_secs(poll_interval_secs.max(1));
        let timeout = Duration::from_secs(timeout_secs.max(30));
        let started = std::time::Instant::now();
        let mut last_status: Option<i32> = None;
        let mut last_report = std::time::Instant::now() - Duration::from_secs(60);

        loop {
            if should_cancel.as_ref().is_some_and(|f| f()) {
                let _ = self.cancel_video_task(session, local_id).await;
                return Err(ServerClientError::InvalidResponse(format!(
                    "video task {local_id} cancelled by client"
                )));
            }
            let record = self.get_video_task(session, local_id).await?;
            let elapsed = started.elapsed().as_secs();
            let status_changed = last_status != Some(record.status);
            let report_due = last_report.elapsed() >= Duration::from_secs(30);
            if let Some(ref mut cb) = on_progress
                && (status_changed || report_due)
            {
                cb(&record, elapsed);
                last_status = Some(record.status);
                last_report = std::time::Instant::now();
            }
            if record.is_terminal() {
                return Ok(record);
            }
            if started.elapsed() >= timeout {
                return Err(ServerClientError::InvalidResponse(format!(
                    "video task {local_id} timed out after {}s (status={})",
                    timeout.as_secs(),
                    record.status
                )));
            }
            debug!(local_id, status = record.status, "polling video task");
            tokio::time::sleep(interval).await;
        }
    }

    /// Create a Seedance video task and poll until completion.
    pub async fn generate_video(
        &self,
        session: &ServerSession,
        body: Value,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        self.generate_video_with_timeout(session, body, DEFAULT_VIDEO_POLL_TIMEOUT_SECS)
            .await
    }

    /// Create a Seedance video task and poll until completion with a custom timeout.
    pub async fn generate_video_with_timeout(
        &self,
        session: &ServerSession,
        body: Value,
        timeout_secs: u64,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        self.generate_video_with_timeout_and_progress(session, body, timeout_secs, None)
            .await
    }

    /// Create a Seedance video task and poll with optional progress callbacks.
    pub async fn generate_video_with_timeout_and_progress(
        &self,
        session: &ServerSession,
        body: Value,
        timeout_secs: u64,
        on_progress: Option<VideoTaskProgressFn>,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        self.generate_video_with_timeout_and_progress_cancellable(
            session,
            body,
            timeout_secs,
            on_progress,
            None,
            None,
        )
        .await
    }

    /// Create a Seedance video task and poll with optional progress + cancellation hooks.
    pub async fn generate_video_with_timeout_and_progress_cancellable(
        &self,
        session: &ServerSession,
        body: Value,
        timeout_secs: u64,
        on_progress: Option<VideoTaskProgressFn>,
        should_cancel: Option<Arc<dyn Fn() -> bool + Send + Sync>>,
        on_task_created: Option<Box<dyn FnMut(i64) + Send>>,
    ) -> Result<VideoTaskRecord, ServerClientError> {
        let created: CreateVideoTaskResponse =
            self.create_video_task_with_retry(session, body).await?;
        if let Some(mut cb) = on_task_created {
            cb(created.id);
        }
        self.poll_video_task_with_progress(
            session,
            created.id,
            DEFAULT_VIDEO_POLL_INTERVAL_SECS,
            timeout_secs.max(30),
            on_progress,
            should_cancel,
        )
        .await
    }

    /// Build an Ark-compatible video create body from high-level parameters.
    pub fn build_video_create_body(
        model: &str,
        prompt: &str,
        image_url: Option<&str>,
        duration: Option<u32>,
        aspect_ratio: &str,
        resolution: Option<&str>,
        negative_prompt: Option<&str>,
        seed: Option<i64>,
        watermark: bool,
    ) -> Value {
        Self::build_video_create_params(VideoCreateParams {
            model: model.to_string(),
            prompt: prompt.to_string(),
            duration,
            aspect_ratio: aspect_ratio.to_string(),
            resolution: resolution.map(str::to_string),
            negative_prompt: negative_prompt.map(str::to_string),
            seed,
            watermark,
            generate_audio: None,
            return_last_frame: None,
            images: image_url
                .filter(|u| !u.trim().is_empty())
                .map(|url| VideoContentImage {
                    url: url.to_string(),
                    role: "first_frame".into(),
                })
                .into_iter()
                .collect(),
            reference_video_url: None,
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        })
    }

    /// Build video task JSON from a full [`VideoCreateParams`] (multimodal).
    pub fn build_video_create_params(params: VideoCreateParams) -> Value {
        params.to_json()
    }

    pub(crate) async fn post_upstream_json(
        &self,
        transport: &HttpTransport,
        path: &str,
        session: &ServerSession,
        body: Value,
    ) -> Result<Value, ServerClientError> {
        let resp = transport.post_json(path, Some(session), body).await?;
        let status = resp.status().as_u16();
        let text = resp
            .text()
            .await
            .map_err(|e| ServerClientError::Http(e.to_string()))?;

        if status == 200 {
            return serde_json::from_str(&text).map_err(|e| {
                ServerClientError::InvalidResponse(format!("upstream image JSON: {e}"))
            });
        }

        if let Ok(env) = FlowyEnvelope::parse_body(&text) {
            return Err(ServerClientError::Api {
                code: env.code,
                msg: env.msg,
            });
        }

        Err(ServerClientError::Http(format!("HTTP {status}: {text}")))
    }
}

fn mime_for_speech_format(format: &str) -> &'static str {
    match format.trim().to_ascii_lowercase().as_str() {
        "wav" => "audio/wav",
        "opus" => "audio/ogg",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "pcm" | "pcm16" => "audio/pcm",
        _ => "audio/mpeg",
    }
}

fn decode_speech_response_bytes(
    bytes: &[u8],
    content_type: Option<&str>,
    format: &str,
) -> Result<(Vec<u8>, String), ServerClientError> {
    let looks_json = content_type.is_some_and(|m| m.contains("json"))
        || bytes.first().is_some_and(|b| *b == b'{');
    if !looks_json {
        let mime = content_type
            .filter(|m| m.starts_with("audio/"))
            .unwrap_or_else(|| mime_for_speech_format(format))
            .to_owned();
        return Ok((bytes.to_vec(), mime));
    }
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|e| ServerClientError::InvalidResponse(format!("TTS JSON: {e}")))?;
    if let Some(data) = value
        .get("data")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        use base64::Engine;
        let audio = base64::engine::general_purpose::STANDARD
            .decode(data)
            .map_err(|e| ServerClientError::InvalidResponse(format!("TTS base64: {e}")))?;
        return Ok((audio, mime_for_speech_format(format).to_owned()));
    }
    if let Some(url) = value
        .pointer("/audio/url")
        .or_else(|| value.get("url"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    {
        return Err(ServerClientError::InvalidResponse(format!(
            "TTS returned URL instead of inline audio: {url}"
        )));
    }
    Err(ServerClientError::InvalidResponse(
        "TTS response missing audio payload".into(),
    ))
}

/// Map local video task status to a human-readable label.
pub fn video_task_status_label(status: i32) -> &'static str {
    match status {
        1 => "queued",
        2 => "running",
        3 => "cancelled",
        4 => "succeeded",
        5 => "failed",
        6 => "expired",
        _ => "unknown",
    }
}

/// User-facing Chinese status for gateway progress messages.
pub fn video_task_status_user_message_zh(status: i32, elapsed_secs: u64) -> String {
    match status {
        1 => format!("视频任务已提交，正在排队（已等待 {elapsed_secs} 秒）"),
        2 => format!("云端正在渲染视频（已等待 {elapsed_secs} 秒，通常还需 1–5 分钟）"),
        4 => "视频生成完成，正在获取下载链接…".into(),
        5 => "视频生成失败，正在整理错误信息…".into(),
        6 => "视频任务已超时，正在结束…".into(),
        3 => "视频任务已取消".into(),
        _ => format!(
            "正在处理视频任务（状态 {}，已等待 {elapsed_secs} 秒）",
            video_task_status_label(status)
        ),
    }
}

/// Error message for terminal non-success video statuses.
pub fn video_task_failure_message(record: &VideoTaskRecord) -> String {
    let detail = record
        .failure_detail()
        .map(|d| format!(": {d}"))
        .unwrap_or_default();
    match record.status {
        VIDEO_TASK_STATUS_FAILED => format!("video generation failed{detail}"),
        VIDEO_TASK_STATUS_EXPIRED => format!("video task expired{detail}"),
        VIDEO_TASK_STATUS_CANCELLED => format!("video task cancelled{detail}"),
        _ => format!(
            "video task ended with status {} ({}){detail}",
            record.status,
            video_task_status_label(record.status)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flowy::media_types::VideoTaskRecord;
    use nomi_config::ServerConfig;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn test_config(base_url: &str) -> ServerConfig {
        ServerConfig {
            base_url: base_url.to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn build_flowy_image_body_wraps_prompt_as_input_messages() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-z-image-turbo".into(),
            prompt: "a cat".into(),
            image_url: None,
            image_urls: vec![],
            extra: Value::Null,
        });
        assert_eq!(body["model"], json!("AIPC-z-image-turbo"));
        assert!(body.get("prompt").is_none());
        let content = body["input"]["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1);
        assert_eq!(content[0]["text"], json!("a cat"));
        assert_eq!(body["parameters"]["size"], json!("1280*720"));
    }

    #[test]
    fn build_flowy_image_body_ignores_reference_image_in_content() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-z-image-turbo".into(),
            prompt: "side view".into(),
            image_url: Some("data:image/png;base64,abc".into()),
            image_urls: vec![],
            extra: Value::Null,
        });
        let content = body["input"]["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 1, "Z-Image allows exactly one text part");
        assert!(content[0].get("image").is_none());
        let text = content[0]["text"].as_str().unwrap();
        assert!(text.contains("side view"));
        assert!(text.to_ascii_lowercase().contains("same character"));
    }

    #[test]
    fn build_flowy_image_body_embeds_reference_for_non_zimage() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-wanx-v1".into(),
            prompt: "reframe camera".into(),
            image_url: Some("data:image/png;base64,abc".into()),
            image_urls: vec![],
            extra: Value::Null,
        });
        let content = body["input"]["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["image"], json!("data:image/png;base64,abc"));
        assert_eq!(content[1]["text"], json!("reframe camera"));
    }

    #[test]
    fn build_flowy_image_body_seedream_uses_top_level_prompt() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-lite-260128".into(),
            prompt: "a red fox in snow".into(),
            image_url: None,
            image_urls: vec![],
            extra: Value::Null,
        });
        assert_eq!(body["prompt"], json!("a red fox in snow"));
        assert!(body.get("input").is_none(), "Seedream must not use DashScope input.messages");
        assert_eq!(body["size"], json!("2K"));
        assert_eq!(body["response_format"], json!("url"));
        assert_eq!(body["sequential_image_generation"], json!("disabled"));
    }

    #[test]
    fn build_flowy_image_body_seedream_pro_omits_sequential_image_generation() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-pro-260628".into(),
            prompt: "a red fox in snow".into(),
            image_url: None,
            image_urls: vec![],
            extra: json!({ "sequential_image_generation": "disabled" }),
        });
        assert_eq!(body["prompt"], json!("a red fox in snow"));
        assert_eq!(body["size"], json!("2K"));
        assert!(
            body.get("sequential_image_generation").is_none(),
            "Seedream 5.0 Pro rejects sequential_image_generation entirely"
        );
    }

    #[test]
    fn build_flowy_image_body_seedream_flash_omits_sequential_image_generation() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-flash-260915".into(),
            prompt: "a red fox in snow".into(),
            image_url: None,
            image_urls: vec![],
            extra: json!({
                "sequential_image_generation": "disabled",
                "sequential_image_generation_options": { "max_images": 1 },
                "stream": false,
                "tools": [{ "type": "web_search" }]
            }),
        });
        assert_eq!(body["prompt"], json!("a red fox in snow"));
        assert_eq!(body["size"], json!("2K"));
        assert_eq!(body["watermark"], json!(false));
        assert!(
            body.get("sequential_image_generation").is_none(),
            "Seedream 5.0 Flash rejects sequential_image_generation entirely"
        );
        assert!(body.get("sequential_image_generation_options").is_none());
        assert!(body.get("stream").is_none());
        assert!(body.get("tools").is_none());
    }

    #[test]
    fn build_flowy_image_body_seedream_55_omits_sequential_image_generation() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-5-261028".into(),
            prompt: "a red fox in snow".into(),
            image_url: None,
            image_urls: vec![],
            extra: json!({ "sequential_image_generation": "auto" }),
        });
        assert!(
            body.get("sequential_image_generation").is_none(),
            "Seedream 5.5 rejects sequential_image_generation entirely"
        );
    }

    #[test]
    fn build_flowy_image_body_seedream_flash_shaped_extra_strips_group_fields() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-flash-260915".into(),
            prompt: "ignored".into(),
            image_url: None,
            image_urls: vec![],
            extra: json!({
                "prompt": "from extra",
                "sequential_image_generation": "disabled",
                "stream": false
            }),
        });
        assert_eq!(body["prompt"], json!("from extra"));
        assert!(body.get("sequential_image_generation").is_none());
        assert!(body.get("stream").is_none());
    }

    #[test]
    fn build_flowy_image_body_seedream_embeds_reference_as_image_array() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-lite-260128".into(),
            prompt: "same character, side view".into(),
            image_url: Some("data:image/png;base64,abc".into()),
            image_urls: vec![],
            extra: Value::Null,
        });
        assert_eq!(body["prompt"], json!("same character, side view"));
        assert_eq!(
            body["image"],
            json!(["data:image/png;base64,abc"])
        );
        assert!(body.get("input").is_none());
    }

    #[test]
    fn build_flowy_image_body_seedream_embeds_multiple_reference_urls() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-doubao-seedream-5-0-lite-260128".into(),
            prompt: "same cast in the empty set".into(),
            image_url: None,
            image_urls: vec![
                "https://cdn.example/cast.png".into(),
                "https://cdn.example/set.png".into(),
            ],
            extra: Value::Null,
        });
        assert_eq!(
            body["image"],
            json!([
                "https://cdn.example/cast.png",
                "https://cdn.example/set.png"
            ])
        );
    }

    #[test]
    fn build_flowy_image_body_truncates_long_prompt() {
        let long = "字".repeat(900);
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-z-image-turbo".into(),
            prompt: long,
            image_url: None,
            image_urls: vec![],
            extra: Value::Null,
        });
        let text = body["input"]["messages"][0]["content"][0]["text"]
            .as_str()
            .unwrap();
        assert_eq!(text.chars().count(), 800);
    }

    #[test]
    fn build_flowy_image_body_respects_caller_input() {
        let body = build_flowy_image_body(&ImageGenerationRequest {
            model: "AIPC-z-image-turbo".into(),
            prompt: "ignored".into(),
            image_url: None,
            image_urls: vec![],
            extra: json!({
                "input": {
                    "messages": [{
                        "role": "user",
                        "content": [{"text": "from extra"}]
                    }]
                },
                "parameters": { "size": "1024*1024" }
            }),
        });
        assert_eq!(
            body["input"]["messages"][0]["content"][0]["text"],
            json!("from extra")
        );
        assert_eq!(body["parameters"]["size"], json!("1024*1024"));
    }

    #[test]
    fn video_task_status_user_message_zh_covers_queue_and_running() {
        assert!(video_task_status_user_message_zh(1, 5).contains("排队"));
        assert!(video_task_status_user_message_zh(2, 30).contains("渲染"));
    }

    #[test]
    fn retryable_video_upstream_errors_include_502() {
        assert!(is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 502,
            msg: "Video generation service is temporarily unavailable".into(),
        }));
        assert!(!is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 400,
            msg: "bad request".into(),
        }));
    }

    #[test]
    fn sensitive_content_errors_are_never_retryable() {
        // Flowy often wraps upstream safety rejections as gateway 502 — retrying the
        // identical payload cannot pass, so the retry loop must stop after one attempt.
        assert!(!is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 502,
            msg: "InputTextSensitiveContentDetected: prompt violates content policy".into(),
        }));
        assert!(!is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 502,
            msg: "SensitiveContentDetected".into(),
        }));
        assert!(!is_retryable_video_upstream_err(&ServerClientError::Http(
            "HTTP 502: InputTextSensitiveContentDetected".into(),
        )));
        assert!(!is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 400,
            msg: "DataInspectionFailed: 内容安全".into(),
        }));
        // A genuine transient 502 without a safety marker stays retryable.
        assert!(is_retryable_video_upstream_err(&ServerClientError::Api {
            code: 502,
            msg: "upstream channel timeout".into(),
        }));
    }

    #[test]
    fn build_video_create_body_multimodal() {
        let body = FlowyApiClient::build_video_create_params(VideoCreateParams {
            model: "AIPC-doubao-seedance".into(),
            prompt: "test".into(),
            duration: Some(5),
            aspect_ratio: "16:9".into(),
            resolution: Some("720p".into()),
            negative_prompt: None,
            seed: None,
            watermark: false,
            generate_audio: Some(true),
            return_last_frame: Some(true),
            images: vec![
                VideoContentImage {
                    url: "https://example.com/a.png".into(),
                    role: "first_frame".into(),
                },
                VideoContentImage {
                    url: "https://example.com/b.png".into(),
                    role: "last_frame".into(),
                },
            ],
            reference_video_url: Some("https://example.com/ref.mp4".into()),
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        });
        let content = body["content"].as_array().expect("content");
        assert!(content.len() >= 4);
        assert_eq!(body["generate_audio"], true);
        assert_eq!(body["return_last_frame"], true);
        assert_eq!(body["app"], "flowymes");
    }

    #[test]
    fn video_task_record_parses_last_frame_url() {
        let rec = VideoTaskRecord {
            id: 1,
            task_id: None,
            status: 4,
            credits_consumed: 0,
            result: Some(serde_json::json!({
                "content": {
                    "video_url": "https://cdn.example/v.mp4",
                    "last_frame_url": "https://cdn.example/last.png"
                }
            })),
            created_at: None,
            updated_at: None,
        };
        assert_eq!(
            rec.last_frame_url().as_deref(),
            Some("https://cdn.example/last.png")
        );
        assert_eq!(
            rec.video_url().as_deref(),
            Some("https://cdn.example/v.mp4")
        );
    }

    #[test]
    fn video_task_failure_message_includes_policy_code() {
        let rec = VideoTaskRecord {
            id: 1,
            task_id: None,
            status: VIDEO_TASK_STATUS_FAILED,
            credits_consumed: 0,
            result: Some(serde_json::json!({
                "status": "failed",
                "error": {
                    "code": "OutputVideoSensitiveContentDetected.PolicyViolation",
                    "message": "The request failed because the output video may be related to copyright restrictions."
                }
            })),
            created_at: None,
            updated_at: None,
        };
        let msg = video_task_failure_message(&rec);
        assert!(msg.contains("OutputVideoSensitiveContentDetected.PolicyViolation"));
        assert!(msg.contains("copyright restrictions"));
        assert!(!msg.ends_with(": failed"));
    }

    #[test]
    fn build_video_create_body_text_only() {
        let body = FlowyApiClient::build_video_create_body(
            "flowy/doubao-seedance-1-0-pro",
            "a cat in the sun",
            None,
            Some(5),
            "16:9",
            Some("720p"),
            None,
            None,
            false,
        );
        assert_eq!(body["model"], "flowy/doubao-seedance-1-0-pro");
        assert_eq!(body["duration"], 5);
        assert_eq!(body["ratio"], "16:9");
        assert!(body["content"].is_array());
        assert_eq!(body["app"], "flowymes");
    }

    #[test]
    fn build_minimax_h3_text_only_body() {
        use crate::flowy::media_types::is_minimax_h3_model;
        assert!(is_minimax_h3_model("flowy/MiniMax-H3"));
        assert!(is_minimax_h3_model("AIPC-MiniMax-H3"));

        let body = FlowyApiClient::build_video_create_params(VideoCreateParams {
            model: "flowy/MiniMax-H3".into(),
            prompt: "海边日落".into(),
            duration: Some(5),
            aspect_ratio: "16:9".into(),
            resolution: Some("720p".into()),
            negative_prompt: Some("blur".into()),
            seed: Some(1),
            watermark: true,
            generate_audio: Some(true),
            return_last_frame: Some(true),
            images: vec![],
            reference_video_url: None,
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        });
        assert_eq!(body["model"], "flowy/MiniMax-H3");
        assert_eq!(body["resolution"], "768P");
        assert_eq!(body["duration"], 5);
        assert_eq!(body["ratio"], "16:9");
        assert_eq!(body["aigc_watermark"], true);
        assert_eq!(body["app"], "flowymes");
        assert!(body.get("watermark").is_none());
        assert!(body.get("generate_audio").is_none());
        assert!(body.get("return_last_frame").is_none());
        assert!(body.get("negative_prompt").is_none());
        assert!(body.get("seed").is_none());
    }

    #[test]
    fn build_minimax_h3_i2v_uses_adaptive_ratio() {
        let body = FlowyApiClient::build_video_create_params(VideoCreateParams {
            model: "flowy/MiniMax-H3".into(),
            prompt: "镜头推进".into(),
            duration: Some(6),
            aspect_ratio: "16:9".into(),
            resolution: Some("2K".into()),
            negative_prompt: None,
            seed: None,
            watermark: false,
            generate_audio: None,
            return_last_frame: None,
            images: vec![VideoContentImage {
                url: "https://example.com/first.png".into(),
                role: "first_frame".into(),
            }],
            reference_video_url: None,
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        });
        assert_eq!(body["ratio"], "adaptive");
        assert_eq!(body["resolution"], "2K");
        assert_eq!(body["duration"], 6);
        assert!(body.get("aigc_watermark").is_none());
    }

    #[test]
    fn build_wan3_text_only_body() {
        use crate::flowy::media_types::is_wan3_model;
        assert!(is_wan3_model("flowy/wan3.0-video"));
        assert!(is_wan3_model("AIPC-wan3.0-video-prime"));
        assert!(is_wan3_model("Wan 3.0"));
        assert!(!is_wan3_model("flowy/MiniMax-H3"));
        assert!(!is_wan3_model("flowy/doubao-seedance-1-0-pro"));

        let body = FlowyApiClient::build_video_create_params(VideoCreateParams {
            model: "flowy/wan3.0-video".into(),
            prompt: "月光下的屋顶".into(),
            duration: Some(5),
            aspect_ratio: "16:9".into(),
            resolution: Some("720p".into()),
            negative_prompt: Some("blur".into()),
            seed: Some(7),
            watermark: true,
            generate_audio: Some(true),
            return_last_frame: Some(true),
            images: vec![],
            reference_video_url: None,
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        });
        assert_eq!(body["model"], "flowy/wan3.0-video");
        assert_eq!(body["input"]["prompt"], "月光下的屋顶");
        assert_eq!(body["parameters"]["duration"], 5);
        assert_eq!(body["parameters"]["resolution"], "720P");
        assert_eq!(body["parameters"]["ratio"], "16:9");
        assert_eq!(body["parameters"]["audio"], true);
        assert_eq!(body["parameters"]["watermark"], true);
        assert_eq!(body["parameters"]["seed"], 7);
        assert_eq!(body["app"], "flowymes");
        assert!(body.get("content").is_none());
        assert!(body.get("generate_audio").is_none());
        assert!(body.get("return_last_frame").is_none());
        assert!(body.get("negative_prompt").is_none());
        assert!(body.get("input").unwrap().get("media").is_none());
    }

    #[test]
    fn build_wan3_i2v_uses_adaptive_ratio() {
        let body = FlowyApiClient::build_video_create_params(VideoCreateParams {
            model: "AIPC-wan3.0-video-prime".into(),
            prompt: "镜头推进".into(),
            duration: Some(8),
            aspect_ratio: "16:9".into(),
            resolution: Some("1080p".into()),
            negative_prompt: None,
            seed: None,
            watermark: false,
            generate_audio: None,
            return_last_frame: None,
            images: vec![VideoContentImage {
                url: "https://example.com/first.png".into(),
                role: "first_frame".into(),
            }],
            reference_video_url: None,
            reference_audio_url: None,
            reference_audio_urls: Vec::new(),
        });
        assert_eq!(body["parameters"]["ratio"], "adaptive");
        assert_eq!(body["parameters"]["resolution"], "1080P");
        assert_eq!(body["parameters"]["duration"], 8);
        assert_eq!(body["parameters"]["audio"], true);
        assert_eq!(body["input"]["media"][0]["type"], "first_frame");
        assert_eq!(body["input"]["media"][0]["url"], "https://example.com/first.png");
        assert!(body.get("content").is_none());
    }

    #[test]
    fn video_task_record_falls_back_to_content_url() {
        let rec = VideoTaskRecord {
            id: 1,
            task_id: None,
            status: 4,
            credits_consumed: 0,
            result: Some(serde_json::json!({
                "content": { "url": "https://cdn.example/h3.mp4" }
            })),
            created_at: None,
            updated_at: None,
        };
        assert_eq!(
            rec.video_url().as_deref(),
            Some("https://cdn.example/h3.mp4")
        );
    }

    #[test]
    fn build_video_create_body_with_first_frame() {
        let body = FlowyApiClient::build_video_create_body(
            "flowy/doubao-seedance-1-0-pro",
            "animate this",
            Some("https://example.com/frame.png"),
            Some(8),
            "9:16",
            None,
            None,
            None,
            false,
        );
        let content = body["content"].as_array().expect("content array");
        assert_eq!(content.len(), 2);
        assert_eq!(content[1]["role"], "first_frame");
    }

    #[tokio::test]
    async fn create_and_poll_video_task_success() {
        let business = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/video/generations/tasks"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"code":200,"msg":"ok","data":{"id":42}}"#),
            )
            .mount(&business)
            .await;

        let poll_count = std::sync::atomic::AtomicU32::new(0);
        Mock::given(method("GET"))
            .and(path("/video/generations/tasks/42"))
            .respond_with(move |_: &wiremock::Request| {
                let n = poll_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                let status = if n >= 2 { 4 } else { 2 };
                ResponseTemplate::new(200).set_body_string(format!(
                    r#"{{"code":200,"msg":"ok","data":{{"id":42,"status":{status},"result":{{"content":{{"video_url":"https://cdn.example/v.mp4"}}}}}}}}"#
                ))
            })
            .mount(&business)
            .await;

        let config = test_config(&business.uri());
        let api = FlowyApiClient::new(&config).expect("client");
        let tmp = tempfile::tempdir().expect("tmpdir");
        unsafe { std::env::set_var("NOMIFUN_SERVER_TOKEN", "jwt-test") };
        let session = ServerSession::from_config(&config, tmp.path());
        let body = FlowyApiClient::build_video_create_body(
            "flowy/doubao-seedance-1-0-pro",
            "test",
            None,
            Some(5),
            "16:9",
            None,
            None,
            None,
            false,
        );
        let record = api.generate_video(&session, body).await.expect("video");
        assert!(record.is_success());
        assert_eq!(
            record.video_url().as_deref(),
            Some("https://cdn.example/v.mp4")
        );
    }

    #[test]
    fn video_task_record_parses_credits_consumed() {
        let rec: VideoTaskRecord = serde_json::from_value(serde_json::json!({
            "id": 12345,
            "task_id": "abc",
            "status": 4,
            "credits_consumed": 5200,
            "result": { "content": { "video_url": "https://cdn.example/v.mp4" } }
        }))
        .expect("parse");
        assert_eq!(rec.credits_consumed, 5200);
        assert_eq!(rec.id, 12345);
    }

    #[test]
    fn video_task_record_terminal_detection() {
        let mut rec = VideoTaskRecord {
            id: 1,
            task_id: None,
            status: 2,
            credits_consumed: 0,
            result: None,
            created_at: None,
            updated_at: None,
        };
        assert!(!rec.is_terminal());
        rec.status = 4;
        assert!(rec.is_terminal());
        assert!(rec.is_success());
    }
}
