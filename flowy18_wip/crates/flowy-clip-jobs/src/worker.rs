//! Submit, poll, download. Resume keeps a remote id instead of charging again.

use std::thread;
use std::time::Duration;

use flowy_auth::AuthClient;
use flowy_media_gateway::{
    VIDEO_TASKS_PATH, VideoImage, VideoRequest, build_video_body,
    created_task_id, envelope_data, fit_duration, fit_resolution,
    get_path_with_headers, post_json_with_headers, video_task,
};
use flowy_media_jobs::{HttpPort, MediaPort};

use crate::store::{ClipStatus, ClipStore, ClipTask};

pub struct ClipWorker {
    store: ClipStore,
    token: String,
}

impl std::fmt::Debug for ClipWorker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClipWorker")
            .field("store", &self.store)
            .finish_non_exhaustive()
    }
}

impl ClipWorker {
    #[must_use]
    pub fn new(store: ClipStore, token: impl Into<String>) -> Self {
        Self {
            store,
            token: token.into(),
        }
    }

    pub fn run(&self, task_id: &str) -> Result<ClipTask, String> {
        match self.run_inner(task_id) {
            Ok(task) => Ok(task),
            Err(error) => {
                if let Ok(mut task) = self.store.get(task_id)
                    && !matches!(
                        task.status,
                        ClipStatus::Succeeded | ClipStatus::Canceled
                    )
                {
                    let _ = fail(&self.store, &mut task, &error);
                }
                Err(error)
            }
        }
    }

    fn run_inner(&self, task_id: &str) -> Result<ClipTask, String> {
        let mut task = self.store.get(task_id)?;
        if matches!(
            task.status,
            ClipStatus::Succeeded | ClipStatus::Failed | ClipStatus::Canceled
        ) {
            return Ok(task);
        }
        if self.token.trim().is_empty() {
            return fail(&self.store, &mut task, "not signed in");
        }
        if task.status == ClipStatus::Queued
            || (task.remote_id.is_none()
                && task.status != ClipStatus::Submitting)
        {
            self.store.mark_submitting(task_id)?;
            let remote = submit(&self.token, &task)?;
            self.store.mark_running(task_id, remote)?;
            task = self.store.get(task_id)?;
        } else if task.status == ClipStatus::Submitting
            && task.remote_id.is_none()
        {
            return fail(
                &self.store,
                &mut task,
                "submit interrupted before a remote id",
            );
        }
        let remote = task
            .remote_id
            .ok_or_else(|| "missing remote id".to_string())?;
        let url = poll(&self.store, &self.token, &task.id, remote)?;
        let port = HttpPort::new(&self.token);
        let bytes =
            port.download(&url).map_err(|error| format!("{error:?}"))?;
        let scratch = self.store.scratch_path(&task.id);
        flowy_core::fs::write(&scratch, &bytes)
            .map_err(|error| error.to_string())?;
        let media = self.store.media_path(&task.id);
        flowy_core::fs::copy(&scratch, &media)
            .map_err(|error| error.to_string())?;
        task.status = ClipStatus::Succeeded;
        task.progress = 1.0;
        task.media_path = media.to_string_lossy().into_owned();
        task.error = None;
        self.store.update(&task)?;
        self.store.get(task_id)
    }

    pub fn cancel(&self, task_id: &str) -> Result<ClipTask, String> {
        let mut task = self.store.get(task_id)?;
        if matches!(
            task.status,
            ClipStatus::Succeeded | ClipStatus::Failed | ClipStatus::Canceled
        ) {
            return Ok(task);
        }
        if let Some(remote) = task.remote_id
            && !self.token.trim().is_empty()
        {
            let client = AuthClient::from_env();
            let path = format!("{VIDEO_TASKS_PATH}/{remote}");
            let _ =
                flowy_media_gateway::delete_path(&client, &self.token, &path);
        }
        task.status = ClipStatus::Canceled;
        task.error = Some("canceled".into());
        self.store.update(&task)?;
        self.store.get(task_id)
    }
}

pub fn resume_running(store: &ClipStore) -> Result<(), String> {
    for mut task in store.list()? {
        match task.status {
            ClipStatus::Submitting if task.remote_id.is_none() => {
                task.status = ClipStatus::Failed;
                task.error =
                    Some("submit interrupted before a remote id".into());
                store.update(&task)?;
            }
            ClipStatus::Running | ClipStatus::Submitting
                if task.remote_id.is_some() =>
            {
                task.status = ClipStatus::Running;
                store.update(&task)?;
            }
            _ => {}
        }
    }
    Ok(())
}

fn submit(token: &str, task: &ClipTask) -> Result<i64, String> {
    let client = AuthClient::from_env();
    let port = HttpPort::new(token);
    let mut images = Vec::new();
    for path in &task.reference_paths {
        if let Ok(bytes) = flowy_core::fs::read(path) {
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("ref.bin");
            if let Ok(url) = upload(&port, name, &bytes) {
                images.push(VideoImage {
                    url,
                    role: "reference_image".into(),
                });
            }
        }
    }
    let body = build_video_body(&VideoRequest {
        model: task.model.clone(),
        prompt: task.prompt.clone(),
        duration: Some(fit_duration(&task.model, task.duration_secs)),
        aspect_ratio: task.aspect_ratio.clone(),
        resolution: Some(fit_resolution(&task.model, &task.resolution)),
        watermark: false,
        generate_audio: Some(true),
        return_last_frame: Some(true),
        images,
        audios: Vec::new(),
        videos: Vec::new(),
    });
    let headers = [
        ("x-flowy-turn-id", task.id.as_str()),
        ("x-flowy-session-id", task.id.as_str()),
    ];
    let response = post_json_with_headers(
        &client,
        token,
        VIDEO_TASKS_PATH,
        &body,
        &headers,
    )
    .map_err(|error| format!("{error:?}"))?;
    let data = envelope_data(&response.bytes).map_err(str::to_string)?;
    created_task_id(&data).ok_or_else(|| "video task id missing".into())
}

fn poll(
    store: &ClipStore,
    token: &str,
    turn: &str,
    remote: i64,
) -> Result<String, String> {
    let client = AuthClient::from_env();
    let path = format!("{VIDEO_TASKS_PATH}/{remote}");
    let headers = [("x-flowy-turn-id", turn), ("x-flowy-session-id", turn)];
    for attempt in 0..600 {
        let response = get_path_with_headers(&client, token, &path, &headers)
            .map_err(|error| format!("{error:?}"))?;
        let data = envelope_data(&response.bytes).map_err(str::to_string)?;
        if let Some(view) = video_task(&data) {
            if view.succeeded() {
                return view
                    .video_url
                    .ok_or_else(|| "video url missing".into());
            }
            if view.terminal() {
                let detail = data
                    .get("error")
                    .or_else(|| data.get("message"))
                    .or_else(|| data.get("failReason"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("video task failed");
                return Err(detail.to_string());
            }
        }
        if let Ok(task) = store.get(turn)
            && task.status == ClipStatus::Canceled
        {
            return Err("canceled".into());
        }
        if let Ok(mut task) = store.get(turn) {
            let step = f32::from(u16::try_from(attempt + 1).unwrap_or(180));
            task.progress = (0.1 + step / 200.0).min(0.95);
            let _ = store.update(&task);
        }
        thread::sleep(Duration::from_secs(2));
    }
    Err("video task timed out".into())
}

fn upload(port: &HttpPort, name: &str, bytes: &[u8]) -> Result<String, String> {
    let content_type = content_type_for(name);
    let presign = port
        .post_json(
            flowy_media_gateway::OSS_PRESIGN_PATH,
            &flowy_media_gateway::build_presign_body(
                &flowy_media_gateway::PresignRequest {
                    file_name: name.to_string(),
                    content_type: content_type.clone(),
                    expires_seconds: 600,
                },
            ),
        )
        .map_err(|error| format!("{error:?}"))?;
    let grant = flowy_media_gateway::parse_presign(&presign.bytes)
        .map_err(str::to_string)?;
    let headers = flowy_media_gateway::put_headers(&grant, &content_type);
    port.put_bytes(&grant.upload_url, &headers, bytes)
        .map_err(|error| format!("{error:?}"))?;
    Ok(grant.public_url)
}

fn content_type_for(name: &str) -> String {
    match std::path::Path::new(name)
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
        _ => "application/octet-stream".into(),
    }
}

fn fail(
    store: &ClipStore,
    task: &mut ClipTask,
    message: &str,
) -> Result<ClipTask, String> {
    task.status = ClipStatus::Failed;
    task.error = Some(message.into());
    store.update(task)?;
    store.get(&task.id)
}
