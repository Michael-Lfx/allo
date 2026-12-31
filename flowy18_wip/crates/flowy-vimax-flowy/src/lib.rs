//! Signed-in Flowy backends for chat, image, and video.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::thread;
use std::time::Duration;

use base64::Engine;
use flowy_auth::AuthClient;
use flowy_media_gateway::{
    CHAT_COMPLETIONS_PATH, ChatRequest, IMAGE_GENERATIONS_PATH, ImageRequest,
    VIDEO_TASKS_PATH, VideoImage, VideoRequest, build_chat_body,
    build_image_body, build_video_body, chat_text, created_task_id,
    envelope_data, first_https_url, fit_duration, fit_resolution,
    get_path_with_headers, post_json_with_headers, video_task,
};
use flowy_media_jobs::{HttpPort, MediaPort};
use flowy_vimax::{
    VimaxChat, VimaxError, VimaxImage, VimaxResult, VimaxVideo,
    finalize_llm_rewrite, is_image_content_inspection_err,
    llm_rewrite_system_message, llm_rewrite_user_message,
    sanitize_image_prompt, sanitize_image_prompt_strict,
    ultra_safe_fallback_prompt,
};

const TURN_HEADER: &str = "x-flowy-turn-id";
const SESSION_HEADER: &str = "x-flowy-session-id";

#[derive(Clone)]
pub struct FlowyBackends {
    client: AuthClient,
    token: String,
    session_id: String,
    chat_model: String,
    image_model: String,
    video_model: String,
    aspect_ratio: String,
    resolution: String,
    credits: Arc<AtomicI64>,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl std::fmt::Debug for FlowyBackends {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FlowyBackends")
            .field("session_id", &self.session_id)
            .field("chat_model", &self.chat_model)
            .field("image_model", &self.image_model)
            .field("video_model", &self.video_model)
            .finish_non_exhaustive()
    }
}

impl FlowyBackends {
    #[must_use]
    pub fn new(
        token: impl Into<String>,
        session_id: impl Into<String>,
        chat_model: impl Into<String>,
        image_model: impl Into<String>,
        video_model: impl Into<String>,
        aspect_ratio: impl Into<String>,
        resolution: impl Into<String>,
    ) -> Self {
        Self {
            client: AuthClient::from_env(),
            token: token.into(),
            session_id: session_id.into(),
            chat_model: chat_model.into(),
            image_model: image_model.into(),
            video_model: video_model.into(),
            aspect_ratio: aspect_ratio.into(),
            resolution: resolution.into(),
            credits: Arc::new(AtomicI64::new(0)),
            cancel: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    #[must_use]
    pub fn with_cancel(
        mut self,
        cancel: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        self.cancel = cancel;
        self
    }

    const fn headers(&self) -> [(&str, &str); 2] {
        [
            (TURN_HEADER, self.session_id.as_str()),
            (SESSION_HEADER, self.session_id.as_str()),
        ]
    }

    fn require_token(&self) -> VimaxResult<&str> {
        if self.token.trim().is_empty() {
            Err(VimaxError::NotAuthenticated)
        } else {
            Ok(self.token.as_str())
        }
    }
}

impl VimaxChat for FlowyBackends {
    fn complete_text(&self, system: &str, user: &str) -> VimaxResult<String> {
        self.complete_vision(system, user, &[])
    }

    fn complete_vision(
        &self,
        system: &str,
        user_text: &str,
        image_paths: &[&Path],
    ) -> VimaxResult<String> {
        let token = self.require_token()?;
        let mut image_data_urls = Vec::new();
        for path in image_paths {
            if let Ok(bytes) = flowy_core::fs::read(path) {
                let encoded =
                    base64::engine::general_purpose::STANDARD.encode(bytes);
                image_data_urls
                    .push(format!("data:image/jpeg;base64,{encoded}"));
            }
        }
        let body = build_chat_body(&ChatRequest {
            model: nonempty(&self.chat_model, "default"),
            system: system.to_string(),
            user: user_text.to_string(),
            temperature: 0.4,
            max_tokens: 8192,
            image_data_urls,
        });
        let headers = self.headers();
        let response = post_json_with_headers(
            &self.client,
            token,
            CHAT_COMPLETIONS_PATH,
            &body,
            &headers,
        )
        .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        let value: serde_json::Value = serde_json::from_slice(&response.bytes)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        chat_text(&value).ok_or_else(|| VimaxError::msg("empty chat reply"))
    }
}

impl VimaxImage for FlowyBackends {
    fn generate(
        &self,
        prompt: &str,
        ref_image_paths: &[&Path],
        out_path: &Path,
    ) -> VimaxResult<()> {
        let token = self.require_token()?;
        let port = HttpPort::new(token);
        let mut image_urls = Vec::new();
        for path in ref_image_paths {
            if let Some(url) = upload_local(&port, path)? {
                image_urls.push(url);
            }
        }
        let model = nonempty(&self.image_model, "seedream");
        let tier1 = sanitize_image_prompt(prompt);
        let err1 = match self.generate_image_once(
            token,
            &port,
            &model,
            &tier1,
            &image_urls,
            out_path,
        ) {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        let raw1 = err1.to_string();
        if !is_image_content_inspection_err(&raw1) {
            return Err(err1);
        }
        let tier2 = sanitize_image_prompt_strict(prompt);
        if let Err(err2) = self.generate_image_once(
            token,
            &port,
            &model,
            &tier2,
            &image_urls,
            out_path,
        ) {
            let raw2 = err2.to_string();
            if !is_image_content_inspection_err(&raw2) {
                return Err(err2);
            }
            let tier3 = self
                .rewrite_image_prompt(prompt)
                .unwrap_or_else(|| sanitize_image_prompt_strict(&tier2));
            if let Err(err3) = self.generate_image_once(
                token,
                &port,
                &model,
                &tier3,
                &image_urls,
                out_path,
            ) {
                let raw3 = err3.to_string();
                if !is_image_content_inspection_err(&raw3) {
                    return Err(err3);
                }
                let tier4 = ultra_safe_fallback_prompt(prompt);
                self.generate_image_once(
                    token,
                    &port,
                    &model,
                    &tier4,
                    &image_urls,
                    out_path,
                )
                .map_err(|err4| {
                    VimaxError::msg(format!(
                        "content inspection persisted after lexical+LLM+ultra-safe retries. first={raw1}; strict={raw2}; llm={raw3}; final={err4}"
                    ))
                })?;
            }
        }
        Ok(())
    }
}

impl FlowyBackends {
    fn generate_image_once(
        &self,
        token: &str,
        port: &HttpPort,
        model: &str,
        prompt: &str,
        image_urls: &[String],
        out_path: &Path,
    ) -> VimaxResult<()> {
        let body = build_image_body(&ImageRequest {
            model: model.to_string(),
            prompt: prompt.to_string(),
            image_urls: image_urls.to_vec(),
            size: image_size(&self.aspect_ratio),
            extra: serde_json::json!({}),
        });
        let headers = self.headers();
        let response = post_json_with_headers(
            &self.client,
            token,
            IMAGE_GENERATIONS_PATH,
            &body,
            &headers,
        )
        .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        let value: serde_json::Value = serde_json::from_slice(&response.bytes)
            .unwrap_or(serde_json::Value::Null);
        let url = first_https_url(&value)
            .ok_or_else(|| VimaxError::msg("image response had no file"))?;
        let bytes = port
            .download(&url)
            .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        if let Some(parent) = out_path.parent() {
            flowy_core::fs::create_dir_all(parent)?;
        }
        flowy_core::fs::write(out_path, bytes)?;
        Ok(())
    }

    fn rewrite_image_prompt(&self, original: &str) -> Option<String> {
        let raw = self
            .complete_text(
                llm_rewrite_system_message(),
                &llm_rewrite_user_message(original),
            )
            .ok()?;
        Some(finalize_llm_rewrite(&raw, original))
    }
}

impl VimaxVideo for FlowyBackends {
    fn generate(
        &self,
        prompt: &str,
        first_frame: Option<&Path>,
        ref_images: &[&Path],
        duration_secs: u32,
        out_path: &Path,
    ) -> VimaxResult<()> {
        let token = self.require_token()?;
        let port = HttpPort::new(token);
        let mut images = Vec::new();
        if let Some(frame) = first_frame
            && let Some(url) = upload_local(&port, frame)?
        {
            images.push(VideoImage {
                url,
                role: "first_frame".into(),
            });
        }
        for path in ref_images {
            if let Some(url) = upload_local(&port, path)? {
                images.push(VideoImage {
                    url,
                    role: "reference_image".into(),
                });
            }
        }
        let model = nonempty(&self.video_model, "wan3.0");
        let body = build_video_body(&VideoRequest {
            model: model.clone(),
            prompt: prompt.to_string(),
            duration: Some(fit_duration(&model, duration_secs)),
            aspect_ratio: nonempty(&self.aspect_ratio, "9:16"),
            resolution: Some(fit_resolution(&model, &self.resolution)),
            watermark: false,
            generate_audio: Some(true),
            return_last_frame: Some(true),
            images,
            audios: Vec::new(),
            videos: Vec::new(),
        });
        let headers = self.headers();
        let created = post_json_with_headers(
            &self.client,
            token,
            VIDEO_TASKS_PATH,
            &body,
            &headers,
        )
        .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        let data = envelope_data(&created.bytes)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        let task_id = created_task_id(&data)
            .ok_or_else(|| VimaxError::msg("video task id missing"))?;
        let poll =
            poll_video(&self.client, token, &headers, task_id, &self.cancel)?;
        self.credits.store(poll.credits, Ordering::SeqCst);
        let bytes = port
            .download(&poll.video_url)
            .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        if let Some(parent) = out_path.parent() {
            flowy_core::fs::create_dir_all(parent)?;
        }
        flowy_core::fs::write(out_path, bytes)?;
        if let Some(frame_url) = poll.last_frame_url
            && let Some(parent) = out_path.parent()
            && let Ok(frame) = port.download(&frame_url)
        {
            let _ = flowy_core::fs::write(
                parent.join("video_last_frame.png"),
                frame,
            );
        }
        Ok(())
    }

    fn credits_consumed(&self) -> i64 {
        self.credits.load(Ordering::SeqCst)
    }
}

struct VideoPoll {
    video_url: String,
    last_frame_url: Option<String>,
    credits: i64,
}

fn poll_video(
    client: &AuthClient,
    token: &str,
    headers: &[(&str, &str)],
    task_id: i64,
    cancel: &std::sync::atomic::AtomicBool,
) -> VimaxResult<VideoPoll> {
    let path = format!("{VIDEO_TASKS_PATH}/{task_id}");
    for _ in 0..600 {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(VimaxError::Cancelled);
        }
        let response = get_path_with_headers(client, token, &path, headers)
            .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
        let data = envelope_data(&response.bytes)
            .map_err(|error| VimaxError::msg(error.to_string()))?;
        if let Some(view) = video_task(&data) {
            if view.succeeded() {
                return Ok(VideoPoll {
                    video_url: view
                        .video_url
                        .ok_or_else(|| VimaxError::msg("video url missing"))?,
                    last_frame_url: view.last_frame_url,
                    credits: view.credits_consumed.unwrap_or(0),
                });
            }
            if view.terminal() {
                let detail = data
                    .get("error")
                    .or_else(|| data.get("message"))
                    .or_else(|| data.get("failReason"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("video task failed");
                return Err(VimaxError::msg(detail.to_string()));
            }
        }
        thread::sleep(Duration::from_secs(2));
    }
    Err(VimaxError::msg("video task timed out"))
}

fn upload_local(port: &HttpPort, path: &Path) -> VimaxResult<Option<String>> {
    if !flowy_core::fs::is_file(path) {
        return Ok(None);
    }
    let bytes = flowy_core::fs::read(path)?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("ref.bin");
    let presign = port
        .post_json(
            flowy_media_gateway::OSS_PRESIGN_PATH,
            &flowy_media_gateway::build_presign_body(
                &flowy_media_gateway::PresignRequest {
                    file_name: name.to_string(),
                    content_type: content_type_for(path),
                    expires_seconds: 600,
                },
            ),
        )
        .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
    let grant = flowy_media_gateway::parse_presign(&presign.bytes)
        .map_err(|error| VimaxError::msg(error.to_string()))?;
    let content_type = content_type_for(path);
    let headers = flowy_media_gateway::put_headers(&grant, &content_type);
    port.put_bytes(&grant.upload_url, &headers, &bytes)
        .map_err(|error| VimaxError::msg(format!("{error:?}")))?;
    Ok(Some(grant.public_url))
}

fn image_size(aspect: &str) -> String {
    match aspect.trim() {
        "16:9" => "2560x1440".into(),
        "1:1" => "2048x2048".into(),
        "4:3" => "2304x1728".into(),
        "3:4" => "1728x2304".into(),
        "21:9" => "3024x1296".into(),
        _ => "1440x2560".into(),
    }
}

fn content_type_for(path: &Path) -> String {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png".into(),
        "webp" => "image/webp".into(),
        "gif" => "image/gif".into(),
        "jpg" | "jpeg" => "image/jpeg".into(),
        "mp4" => "video/mp4".into(),
        "wav" => "audio/wav".into(),
        "mp3" => "audio/mpeg".into(),
        _ => "application/octet-stream".into(),
    }
}

fn nonempty(value: &str, fallback: &str) -> String {
    if value.trim().is_empty() {
        fallback.to_string()
    } else {
        value.trim().to_string()
    }
}
