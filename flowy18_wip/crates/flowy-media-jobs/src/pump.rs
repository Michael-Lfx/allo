//! One transition per task per pass.
//!
//! A crash after `submitting` and before an upstream id is recorded becomes
//! `submission_unknown` on the next open. A stored result URL is downloaded
//! again and is not submitted again.

use std::path::Path;

use flowy_core::fs;
use flowy_media_gateway::{
    IMAGE_GENERATIONS_PATH, ImageRequest, OSS_PRESIGN_PATH, SPEECH_PATH,
    SpeechRequest, VIDEO_CREATE_MAX_ATTEMPTS, VIDEO_TASKS_PATH, VideoImage,
    VideoRequest, build_image_body, build_presign_body, build_speech_body,
    build_video_body, created_task_id, envelope_data, first_https_url,
    is_insufficient_credits, is_sensitive_content, parse_presign, put_headers,
    retry_delay_secs, video_caps, video_task,
};
use flowy_production::{
    ProductionStore, StoreError, TaskFault, TaskRow, TaskStage,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::export::{poster_frame, run_export};
use crate::port::{MediaPort, PortFault};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PumpReport {
    pub submitted: u32,
    pub downloaded: u32,
    pub retried: u32,
    pub failed: u32,
    pub exported: u32,
    pub missing_ffmpeg: bool,
}

/// Download attempts across pump passes, including the first try.
const DOWNLOAD_GIVE_UP: i64 = 6;

enum Outcome {
    Poll { upstream_id: i64 },
    Fetch { url: String },
    File { bytes: Vec<u8> },
    Failed { fault: TaskFault, message: String },
    Again,
}

pub fn pump_all(
    store: &ProductionStore,
    port: &dyn MediaPort,
    ffmpeg: Option<&Path>,
) -> Result<PumpReport, StoreError> {
    store.reconcile()?;
    store.dismiss_resolved_tasks()?;
    resume_delivery(store)?;
    let mut report = PumpReport {
        submitted: 0,
        downloaded: 0,
        retried: 0,
        failed: 0,
        exported: 0,
        missing_ffmpeg: false,
    };
    let tasks = store.open_tasks()?;
    for task in &tasks {
        match task.stage {
            TaskStage::Downloading | TaskStage::Saving
                if task.result_url.is_some() =>
            {
                match download_task(store, port, ffmpeg, task)? {
                    DownloadPass::Saved => {
                        report.downloaded = report.downloaded.saturating_add(1);
                    }
                    DownloadPass::Retry => {
                        report.retried = report.retried.saturating_add(1);
                    }
                    DownloadPass::Failed => {
                        report.failed = report.failed.saturating_add(1);
                    }
                }
            }
            TaskStage::Polling if !poll_task(store, port, task)? => {
                report.failed = report.failed.saturating_add(1);
            }
            _ => {}
        }
    }
    let tasks = store.open_tasks()?;
    let mut video_busy = tasks
        .iter()
        .filter(|task| task.kind == "video" && busy(task.stage))
        .count();
    let mut image_busy = tasks
        .iter()
        .filter(|task| task.kind == "image" && busy(task.stage))
        .count();
    for task in tasks.iter().filter(|task| task.stage == TaskStage::Queued) {
        if task.kind == "video" && video_busy >= 1 {
            continue;
        }
        if task.kind == "image" && image_busy >= 3 {
            continue;
        }
        match submit_task(store, port, task)? {
            SubmitCount::Sent => {
                report.submitted = report.submitted.saturating_add(1);
                if task.kind == "video" {
                    video_busy = video_busy.saturating_add(1);
                }
                if task.kind == "image" {
                    image_busy = image_busy.saturating_add(1);
                }
            }
            SubmitCount::Failed => {
                report.failed = report.failed.saturating_add(1);
            }
        }
    }
    if let Some(binary) = ffmpeg {
        for job in store.queued_exports()? {
            match run_export(store, binary, &job) {
                Ok(_) => {
                    report.exported = report.exported.saturating_add(1);
                    let _ = store.push_wake(1, 0);
                }
                Err(_) => {
                    report.failed = report.failed.saturating_add(1);
                }
            }
        }
    } else if !store.queued_exports()?.is_empty() {
        report.missing_ffmpeg = true;
    }
    Ok(report)
}

pub fn cancel_task(
    store: &ProductionStore,
    port: &dyn MediaPort,
    task_id: &str,
) -> Result<(), StoreError> {
    let task = store.task(task_id)?;
    if let Some(upstream_id) = task.upstream_id {
        let path = format!("{VIDEO_TASKS_PATH}/{upstream_id}");
        let _ = port.delete(&path);
    }
    store.fail_task(task_id, TaskFault::Interrupted, "cancelled")?;
    Ok(())
}

enum SubmitCount {
    Sent,
    Failed,
}

fn submit_task(
    store: &ProductionStore,
    port: &dyn MediaPort,
    task: &TaskRow,
) -> Result<SubmitCount, StoreError> {
    store.mark_submitting(&task.id)?;
    let outcome = match task.kind.as_str() {
        "image" => submit_image(store, port, task),
        "speech" => submit_speech(port, task),
        _ => submit_video(store, port, task),
    };
    apply_outcome(store, &task.id, outcome)?;
    let updated = store.task(&task.id)?;
    Ok(if updated.stage == TaskStage::Failed {
        SubmitCount::Failed
    } else {
        SubmitCount::Sent
    })
}

fn apply_outcome(
    store: &ProductionStore,
    task_id: &str,
    outcome: Result<Outcome, PortFault>,
) -> Result<(), StoreError> {
    match outcome {
        Ok(Outcome::Poll { upstream_id }) => {
            store.note_upstream(task_id, upstream_id)?;
        }
        Ok(Outcome::Fetch { url }) => {
            store.note_result_url(task_id, &url)?;
        }
        Ok(Outcome::File { bytes }) => {
            store_bytes(store, task_id, &bytes, None)?;
        }
        Ok(Outcome::Failed { fault, message }) => {
            store.fail_task(task_id, fault, &message)?;
            let _ = store.push_wake(0, 1);
        }
        Ok(Outcome::Again) => {
            store.requeue_submit(task_id)?;
        }
        Err(PortFault::Transport) => {
            store.fail_task(
                task_id,
                TaskFault::SubmissionUnknown,
                "the submit response was not stored",
            )?;
            let _ = store.push_wake(0, 1);
        }
        Err(PortFault::Auth | PortFault::Body) => {
            store.fail_task(task_id, TaskFault::GenerationFailed, "auth")?;
            let _ = store.push_wake(0, 1);
        }
    }
    Ok(())
}

fn submit_video(
    store: &ProductionStore,
    port: &dyn MediaPort,
    task: &TaskRow,
) -> Result<Outcome, PortFault> {
    let payload = parse_payload(&task.payload_json);
    let model = text_field(&payload, "model");
    let prompt = text_field(&payload, "prompt");
    let caps = video_caps(&model);
    let images = match reference_images(store, port, &payload, caps.max_images)
    {
        Ok(images) => images,
        Err(message) => {
            return Ok(Outcome::Failed {
                fault: TaskFault::GenerationFailed,
                message,
            });
        }
    };
    let audios = match reference_sounds(
        store,
        port,
        &payload,
        "audios",
        caps.max_audios,
    ) {
        Ok(audios) => audios,
        Err(message) => {
            return Ok(Outcome::Failed {
                fault: TaskFault::GenerationFailed,
                message,
            });
        }
    };
    let videos = match reference_sounds(
        store,
        port,
        &payload,
        "videos",
        caps.max_videos,
    ) {
        Ok(videos) => videos,
        Err(message) => {
            return Ok(Outcome::Failed {
                fault: TaskFault::GenerationFailed,
                message,
            });
        }
    };
    let request = VideoRequest {
        model,
        prompt,
        duration: payload
            .get("duration")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok()),
        aspect_ratio: text_field(&payload, "aspect_ratio"),
        resolution: payload
            .get("resolution")
            .and_then(Value::as_str)
            .map(str::to_string),
        watermark: false,
        generate_audio: Some(
            payload
                .get("generate_audio")
                .and_then(Value::as_bool)
                .unwrap_or(true),
        ),
        return_last_frame: payload
            .get("return_last_frame")
            .and_then(Value::as_bool),
        images,
        audios,
        videos,
    };
    let response =
        port.post_json(VIDEO_TASKS_PATH, &build_video_body(&request))?;
    Ok(classify_create(
        response.status,
        &response.bytes,
        task.attempts.saturating_add(1),
    ))
}

fn submit_image(
    store: &ProductionStore,
    port: &dyn MediaPort,
    task: &TaskRow,
) -> Result<Outcome, PortFault> {
    let payload = parse_payload(&task.payload_json);
    let model = text_field(&payload, "model");
    let prompt = text_field(&payload, "prompt");
    let urls = match reference_images(store, port, &payload, 4) {
        Ok(images) => images.into_iter().map(|image| image.url).collect(),
        Err(message) => {
            return Ok(Outcome::Failed {
                fault: TaskFault::GenerationFailed,
                message,
            });
        }
    };
    let body = build_image_body(&ImageRequest {
        model,
        prompt,
        image_urls: urls,
        size: text_field(&payload, "size"),
        extra: json!({}),
    });
    let response = port.post_json(IMAGE_GENERATIONS_PATH, &body)?;
    let text = String::from_utf8_lossy(&response.bytes);
    if is_insufficient_credits(response.status, &text)
        || is_sensitive_content(&text)
    {
        return Ok(Outcome::Failed {
            fault: TaskFault::GenerationFailed,
            message: fault_label(response.status, &text),
        });
    }
    if !(200..300).contains(&response.status) {
        return Ok(retry_or_fail(
            task.attempts.saturating_add(1),
            response.status,
            &text,
        ));
    }
    let value = serde_json::from_slice(&response.bytes).unwrap_or(Value::Null);
    match first_https_url(&value) {
        Some(url) => Ok(Outcome::Fetch { url }),
        None => Ok(Outcome::Failed {
            fault: TaskFault::GenerationFailed,
            message: "image response had no file".into(),
        }),
    }
}

fn submit_speech(
    port: &dyn MediaPort,
    task: &TaskRow,
) -> Result<Outcome, PortFault> {
    let payload = parse_payload(&task.payload_json);
    let body = build_speech_body(&SpeechRequest {
        model: text_field(&payload, "model"),
        input: text_field(&payload, "input"),
        voice: text_field(&payload, "voice"),
        language: text_field(&payload, "language"),
    });
    let response = port.post_json(SPEECH_PATH, &body)?;
    let text = String::from_utf8_lossy(&response.bytes);
    if !(200..300).contains(&response.status) {
        if is_insufficient_credits(response.status, &text)
            || is_sensitive_content(&text)
        {
            return Ok(Outcome::Failed {
                fault: TaskFault::GenerationFailed,
                message: fault_label(response.status, &text),
            });
        }
        return Ok(retry_or_fail(
            task.attempts.saturating_add(1),
            response.status,
            &text,
        ));
    }
    if response.bytes.is_empty() || response.bytes.first() == Some(&b'{') {
        return Ok(Outcome::Failed {
            fault: TaskFault::GenerationFailed,
            message: "speech response was not audio".into(),
        });
    }
    Ok(Outcome::File {
        bytes: response.bytes,
    })
}

fn classify_create(status: u16, bytes: &[u8], attempts: i64) -> Outcome {
    let text = String::from_utf8_lossy(bytes);
    if is_insufficient_credits(status, &text) || is_sensitive_content(&text) {
        return Outcome::Failed {
            fault: TaskFault::GenerationFailed,
            message: fault_label(status, &text),
        };
    }
    if !(200..300).contains(&status) {
        return retry_or_fail(attempts, status, &text);
    }
    let data = envelope_data(bytes).unwrap_or(Value::Null);
    match created_task_id(&data) {
        Some(id) => Outcome::Poll { upstream_id: id },
        None => Outcome::Failed {
            fault: TaskFault::SubmissionUnknown,
            message: "create response had no task id".into(),
        },
    }
}

fn retry_or_fail(attempts: i64, status: u16, body: &str) -> Outcome {
    let attempt = u32::try_from(attempts).unwrap_or(VIDEO_CREATE_MAX_ATTEMPTS);
    if retry_delay_secs(attempt, status, body).is_some() {
        Outcome::Again
    } else {
        Outcome::Failed {
            fault: TaskFault::GenerationFailed,
            message: fault_label(status, body),
        }
    }
}

fn poll_task(
    store: &ProductionStore,
    port: &dyn MediaPort,
    task: &TaskRow,
) -> Result<bool, StoreError> {
    let Some(upstream_id) = task.upstream_id else {
        store.fail_task(
            &task.id,
            TaskFault::SubmissionUnknown,
            "polling without an upstream id",
        )?;
        return Ok(false);
    };
    let path = format!("{VIDEO_TASKS_PATH}/{upstream_id}");
    let response = match port.get(&path) {
        Ok(response) => response,
        Err(PortFault::Transport) => return Ok(true),
        Err(PortFault::Auth | PortFault::Body) => {
            store.fail_task(&task.id, TaskFault::RecoveryFailed, "auth")?;
            return Ok(false);
        }
    };
    let text = String::from_utf8_lossy(&response.bytes);
    if is_sensitive_content(&text) {
        store.fail_task(
            &task.id,
            TaskFault::GenerationFailed,
            "sensitive content",
        )?;
        return Ok(false);
    }
    let Ok(data) = envelope_data(&response.bytes) else {
        return Ok(true);
    };
    let Some(view) = video_task(&data) else {
        return Ok(true);
    };
    if let Some(credits) = view.credits_consumed {
        store.note_credits(&task.id, credits)?;
    }
    if !view.terminal() {
        let progress = match view.status {
            1 => "queued",
            2 => "running",
            _ => "polling",
        };
        store.note_progress(&task.id, progress)?;
        return Ok(true);
    }
    if view.succeeded() {
        if let Some(url) = view.video_url {
            store.note_result_url(&task.id, &url)?;
            return Ok(true);
        }
        store.fail_task(
            &task.id,
            TaskFault::GenerationFailed,
            "no video url",
        )?;
        return Ok(false);
    }
    if view.terminal() {
        store.fail_task(
            &task.id,
            TaskFault::GenerationFailed,
            &format!("status {}", view.status),
        )?;
        return Ok(false);
    }
    Ok(true)
}

enum DownloadPass {
    Saved,
    Retry,
    Failed,
}

fn resume_delivery(store: &ProductionStore) -> Result<(), StoreError> {
    for task in store.open_tasks()? {
        if task.stage == TaskStage::Failed
            && task.fault == Some(TaskFault::DeliveryFailed)
            && task.result_url.is_some()
            && task.attempts < DOWNLOAD_GIVE_UP
        {
            store.resume_download(&task.id)?;
        }
    }
    Ok(())
}

fn download_task(
    store: &ProductionStore,
    port: &dyn MediaPort,
    ffmpeg: Option<&Path>,
    task: &TaskRow,
) -> Result<DownloadPass, StoreError> {
    let Some(url) = task.result_url.clone() else {
        store.fail_task(
            &task.id,
            TaskFault::DeliveryFailed,
            "no result url",
        )?;
        return Ok(DownloadPass::Failed);
    };
    match port.download(&url) {
        Ok(bytes) if !bytes.is_empty() => {
            store_bytes(store, &task.id, &bytes, ffmpeg)?;
            Ok(DownloadPass::Saved)
        }
        Ok(_) | Err(PortFault::Transport | PortFault::Auth) => {
            if task.attempts.saturating_add(1) >= DOWNLOAD_GIVE_UP {
                store.finish_delivery_attempts(&task.id, DOWNLOAD_GIVE_UP)?;
                store.fail_task(
                    &task.id,
                    TaskFault::DeliveryFailed,
                    "download failed",
                )?;
                let _ = store.push_wake(0, 1);
                return Ok(DownloadPass::Failed);
            }
            store.note_delivery_retry(&task.id)?;
            Ok(DownloadPass::Retry)
        }
        Err(PortFault::Body) => {
            store.finish_delivery_attempts(&task.id, DOWNLOAD_GIVE_UP)?;
            store.fail_task(
                &task.id,
                TaskFault::DeliveryFailed,
                "download failed",
            )?;
            let _ = store.push_wake(0, 1);
            Ok(DownloadPass::Failed)
        }
    }
}

fn store_bytes(
    store: &ProductionStore,
    task_id: &str,
    bytes: &[u8],
    ffmpeg: Option<&Path>,
) -> Result<(), StoreError> {
    let task = store.task(task_id)?;
    let rel = if task.kind == "image" {
        let payload = parse_payload(&task.payload_json);
        let styling_id = payload
            .get("styling_id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        if let Some(styling_id) = styling_id {
            store.record_styling_bytes(&styling_id, bytes, "png")?
        } else if let Some(bible_id) = task.bible_id.as_deref() {
            store.record_asset_bytes(bible_id, bytes, "png")?
        } else {
            let rel = hashed_rel("image", bytes);
            store.write_rel(&rel, bytes)?;
            rel
        }
    } else if task.kind == "speech" {
        let rel = hashed_rel("speech", bytes);
        store.write_rel(&rel, bytes)?;
        if let Some(bible_id) = task.bible_id.as_deref() {
            store.record_voice(bible_id, &rel)?;
        }
        rel
    } else {
        let rel = hashed_rel("video", bytes);
        store.write_rel(&rel, bytes)?;
        if let Some(segment_id) = task.segment_id.as_deref() {
            let poster_rel = format!("{rel}.jpg");
            if let Some(binary) = ffmpeg {
                poster_frame(binary, &rel, &poster_rel, store.opus_root());
            }
            let poster = store
                .absolute_rel(&poster_rel)
                .filter(|path| fs::is_file(path))
                .map(|_| poster_rel);
            let primary = store.primary_take(segment_id)?.is_none();
            store.add_take(
                segment_id,
                &rel,
                poster.as_deref(),
                task.upstream_id,
                task.credits_consumed,
                primary,
            )?;
        }
        rel
    };
    store.complete_file(task_id, &rel)?;
    let _ = store.push_wake(1, 0);
    Ok(())
}

fn reference_images(
    store: &ProductionStore,
    port: &dyn MediaPort,
    payload: &Value,
    limit: usize,
) -> Result<Vec<VideoImage>, String> {
    let mut slots = payload
        .get("images")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    slots.sort_by_key(|slot| {
        kind_rank(slot.get("kind").and_then(Value::as_str))
    });
    let mut images = Vec::new();
    for slot in slots.into_iter().take(limit) {
        let url = signed_public_url(store, port, &slot)?;
        let role = slot
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or("reference_image")
            .to_string();
        images.push(VideoImage { url, role });
    }
    Ok(images)
}

fn reference_sounds(
    store: &ProductionStore,
    port: &dyn MediaPort,
    payload: &Value,
    key: &str,
    limit: usize,
) -> Result<Vec<String>, String> {
    let slots = payload
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut urls = Vec::new();
    for slot in slots.into_iter().take(limit) {
        urls.push(signed_public_url(store, port, &slot)?);
    }
    Ok(urls)
}

fn signed_public_url(
    store: &ProductionStore,
    port: &dyn MediaPort,
    slot: &Value,
) -> Result<String, String> {
    if let Some(url) = slot
        .get("url")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| url.starts_with("https://"))
    {
        return Ok(url.to_string());
    }
    let rel = slot
        .get("rel")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing reference file".to_string())?;
    let bytes = store
        .read_rel(rel)
        .map_err(|_| format!("missing reference file {rel}"))?;
    if bytes.is_empty() {
        return Err(format!("reference file {rel} is empty"));
    }
    let mime = media_mime(rel, &bytes);
    presign_put(port, rel, mime, &bytes).map_err(|fault| match fault {
        PortFault::Auth => {
            "reference file needs a signed upload; sign in and try again".into()
        }
        PortFault::Transport | PortFault::Body => {
            "OSS upload failed; sign in and try again".into()
        }
    })
}

fn presign_put(
    port: &dyn MediaPort,
    rel: &str,
    mime: &str,
    bytes: &[u8],
) -> Result<String, PortFault> {
    let name = upload_name(rel, mime);
    let body = build_presign_body(&flowy_media_gateway::PresignRequest {
        file_name: name,
        content_type: mime.to_string(),
        expires_seconds: 900,
    });
    let response = port.post_json(OSS_PRESIGN_PATH, &body)?;
    if response.status == 401 || response.status == 403 {
        return Err(PortFault::Auth);
    }
    if !(200..300).contains(&response.status) {
        return Err(PortFault::Body);
    }
    let grant = parse_presign(&response.bytes).map_err(|fault| {
        if fault == "auth" {
            PortFault::Auth
        } else {
            PortFault::Body
        }
    })?;
    let headers = put_headers(&grant, mime);
    port.put_bytes(&grant.upload_url, &headers, bytes)?;
    if !(grant.public_url.starts_with("https://")
        || grant.public_url.starts_with("http://"))
    {
        return Err(PortFault::Body);
    }
    Ok(grant.public_url)
}

fn media_mime(rel: &str, bytes: &[u8]) -> &'static str {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        return "image/png";
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return "image/jpeg";
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        return "image/webp";
    }
    if bytes.starts_with(b"GIF8") {
        return "image/gif";
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return "audio/wav";
    }
    if bytes.starts_with(b"ID3")
        || (bytes.first() == Some(&0xFF)
            && bytes.get(1).is_some_and(|byte| byte & 0xE0 == 0xE0))
    {
        return "audio/mpeg";
    }
    if bytes.get(4..8) == Some(b"ftyp") {
        return "video/mp4";
    }
    let extension = Path::new(rel).extension();
    if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) {
        "audio/wav"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("mp3")) {
        "audio/mpeg"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("m4a")) {
        "audio/mp4"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("aac")) {
        "audio/aac"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("ogg")) {
        "audio/ogg"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("mp4")) {
        "video/mp4"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("webm")) {
        "video/webm"
    } else if extension.is_some_and(|ext| {
        ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg")
    }) {
        "image/jpeg"
    } else if extension.is_some_and(|ext| ext.eq_ignore_ascii_case("webp")) {
        "image/webp"
    } else {
        "image/png"
    }
}

fn upload_name(rel: &str, mime: &str) -> String {
    let name = rel.rsplit(['/', '\\']).next().unwrap_or("file");
    let stem = Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.trim().is_empty())
        .unwrap_or("file");
    let extension = match mime {
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "audio/wav" => "wav",
        "audio/mpeg" => "mp3",
        "audio/mp4" => "m4a",
        "audio/aac" => "aac",
        "audio/ogg" => "ogg",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => "png",
    };
    format!("{stem}.{extension}")
}

fn parse_payload(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or(Value::Null)
}

fn text_field(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string()
}

fn kind_rank(kind: Option<&str>) -> u8 {
    match kind {
        Some("frame") => 0,
        Some("scene") => 1,
        Some("character") => 2,
        Some("prop") => 3,
        _ => 4,
    }
}

fn fault_label(status: u16, body: &str) -> String {
    if is_insufficient_credits(status, body) {
        return "insufficient_credits".to_string();
    }
    if is_sensitive_content(body) {
        return "sensitive content".to_string();
    }
    let detail = upstream_message(body);
    if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {detail}")
    }
}

fn upstream_message(body: &str) -> String {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.starts_with('<') {
        return String::new();
    }
    let text = serde_json::from_str::<Value>(trimmed).map_or_else(
        |_| trimmed.to_string(),
        |value| {
            let parsed = message_from_json(&value);
            if parsed.is_empty() {
                String::new()
            } else {
                parsed
            }
        },
    );
    clip_message(&text)
}

fn message_from_json(value: &Value) -> String {
    for key in ["msg", "message", "error_message", "detail"] {
        if let Some(text) = value.get(key).and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    if let Some(error) = value.get("error") {
        if let Some(text) = error.as_str() {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
        if let Some(text) = error.get("message").and_then(Value::as_str) {
            let text = text.trim();
            if !text.is_empty() {
                return text.to_string();
            }
        }
    }
    if let Some(text) = value.get("data").and_then(Value::as_str) {
        let text = text.trim();
        if !text.is_empty() {
            return text.to_string();
        }
    }
    value
        .get("data")
        .filter(|data| data.is_object())
        .map_or(String::new(), message_from_json)
}

fn clip_message(text: &str) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (index, ch) in collapsed.chars().enumerate() {
        if index == 180 {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

const fn busy(stage: TaskStage) -> bool {
    matches!(
        stage,
        TaskStage::Submitting
            | TaskStage::Polling
            | TaskStage::Downloading
            | TaskStage::Saving
    )
}

fn push_hex(text: &mut String, byte: u8) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    text.push(char::from(HEX[usize::from(byte >> 4)]));
    text.push(char::from(HEX[usize::from(byte & 0x0f)]));
}

fn hashed_rel(kind: &str, bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        push_hex(&mut hex, byte);
    }
    match kind {
        "image" => format!("素材/images/{hex}.png"),
        "speech" => format!("素材/voice/{hex}.wav"),
        _ => format!("素材/video/{hex}.mp4"),
    }
}

#[cfg(test)]
mod fault_tests {
    use super::fault_label;

    #[test]
    fn a_gateway_error_keeps_the_upstream_message() {
        let body = r#"{"code":400,"msg":"MissingParameter: missing prompt"}"#;
        assert_eq!(
            fault_label(400, body),
            "HTTP 400: MissingParameter: missing prompt"
        );
        let nested = r#"{"error":{"message":"model not found"}}"#;
        assert_eq!(fault_label(404, nested), "HTTP 404: model not found");
    }
}
