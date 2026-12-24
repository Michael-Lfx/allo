//! Studio actions write the creation store. They do not call the gateway.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use flowy_core::fs;
use flowy_core::persistence::atomic_write;
use flowy_creation::{
    CatalogGuard, IdPrefix, OpusLibraryEntry, content_hash, load_catalog,
    new_id, save_text,
};
use flowy_media_compose::time_dialogue;
use flowy_media_gateway::{fit_duration, fit_resolution, video_caps};
use flowy_media_jobs::cancel_task;
use flowy_media_jobs::export_jianying;
use flowy_production::{
    AssetRow, EpisodeRow, MentionSlot, ProductionStore, ProjectRow, StoreError,
    StylingRow, TakeRow, TaskFault, TaskRow, TaskStage, bible_field, bible_rel,
    bind_mentions, cue_lines, image_prompt, import_legacy_json,
    manuscript_is_usable, prose_preview, stored_picture, studios_dir,
    style_presets, visual_notes, write_picture,
};
use serde_json::{Value, json};

use super::pump::{ffmpeg_binary, session_token};

pub(super) struct OpenOpus {
    pub opus_id: String,
    pub folder: String,
    pub title: String,
}

pub(super) fn find_opus(catalog: &Path, opus_id: &str) -> Option<OpenOpus> {
    let loaded = load_catalog(catalog).ok()?;
    let work = loaded
        .works()
        .iter()
        .find(|work| work.opus_id() == opus_id)?;
    Some(OpenOpus {
        opus_id: work.opus_id().to_string(),
        folder: work.folder().to_string(),
        title: work.title().to_string(),
    })
}

pub(super) fn create_project(
    catalog: &Path,
    title: &str,
    aspect: &str,
    style: &str,
) -> Result<String, String> {
    let opus_id = new_id(IdPrefix::Opus).map_err(|_| "id".to_string())?;
    let folder = catalog
        .parent()
        .ok_or_else(|| "catalog".to_string())?
        .join("works")
        .join(&opus_id);
    fs::create_dir_all(&folder).map_err(|_| "folder".to_string())?;
    for name in ["小说", "剧本", "设定集", "笔记", "素材", "成片"]
    {
        fs::create_dir_all(folder.join(name))
            .map_err(|_| "folder".to_string())?;
    }
    let heading = if title.trim().is_empty() {
        "未命名"
    } else {
        title.trim()
    };
    let opus =
        format!("---\nid: {opus_id}\ntitle: {heading}\n---\n\n{heading}\n");
    atomic_write(&folder.join("opus.md"), opus.as_bytes())
        .map_err(|_| "opus".to_string())?;
    let mut guard =
        CatalogGuard::open(catalog).map_err(|_| "catalog".to_string())?;
    guard
        .catalog_mut()
        .adopt_folder(&folder)
        .map_err(|_| "adopt".to_string())?;
    guard.commit().map_err(|_| "catalog".to_string())?;
    let store = open_store(catalog, &opus_id, &folder)
        .map_err(|_| "store".to_string())?;
    store
        .save_project(&ProjectRow {
            opus_id: opus_id.clone(),
            title: heading.to_string(),
            aspect_ratio: aspect.to_string(),
            style_id: style.to_string(),
            status: "draft".to_string(),
        })
        .map_err(|_| "store".to_string())?;
    Ok(opus_id)
}

pub(super) fn open_store(
    catalog: &Path,
    opus_id: &str,
    folder: &Path,
) -> Result<ProductionStore, StoreError> {
    let db = studios_dir(catalog).join(format!("{opus_id}.sqlite"));
    let store = ProductionStore::open(&db, folder)?;
    import_once(catalog, &store)?;
    store.adopt_manuscripts()?;
    ensure_project(catalog, opus_id, folder, &store)?;
    Ok(store)
}

fn ensure_project(
    catalog: &Path,
    opus_id: &str,
    folder: &Path,
    store: &ProductionStore,
) -> Result<(), StoreError> {
    if store.project()?.is_some() {
        return Ok(());
    }
    let title = find_opus(catalog, opus_id).map_or_else(
        || {
            folder.file_name().map_or_else(
                || opus_id.to_string(),
                |name| name.to_string_lossy().into_owned(),
            )
        },
        |open| open.title,
    );
    store.save_project(&ProjectRow {
        opus_id: opus_id.to_string(),
        title,
        aspect_ratio: "9:16".to_string(),
        style_id: "ink".to_string(),
        status: "draft".to_string(),
    })
}

fn import_once(
    catalog: &Path,
    store: &ProductionStore,
) -> Result<(), StoreError> {
    let Some(parent) = catalog.parent() else {
        return Ok(());
    };
    let legacy = parent.join("production.json");
    let marker = parent.join("production.json.imported");
    if fs::is_file(&marker) || !fs::is_file(&legacy) {
        return Ok(());
    }
    let Ok(bytes) = fs::read(&legacy) else {
        return Ok(());
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return Ok(());
    };
    if text.trim().is_empty() {
        return Ok(());
    }
    import_legacy_json(store, &text)?;
    atomic_write(&marker, b"imported\n")?;
    Ok(())
}

pub(super) fn ensure_episode(
    store: &ProductionStore,
    folder: &Path,
    episode_id: Option<&str>,
) -> Result<(String, String), String> {
    if let Some(episode_id) = episode_id.filter(|id| !id.is_empty()) {
        let episode = store
            .episodes()
            .map_err(|_| "store".to_string())?
            .into_iter()
            .find(|episode| episode.id == episode_id)
            .ok_or_else(|| "episode".to_string())?;
        let text = read_script(folder, &episode.script_rel);
        return Ok((episode.id, text));
    }
    let episodes = store.episodes().map_err(|_| "store".to_string())?;
    let number = episodes
        .iter()
        .map(|episode| episode.episode_number)
        .max()
        .unwrap_or(0)
        .saturating_add(1);
    let scene = new_id(IdPrefix::Scene).map_err(|_| "id".to_string())?;
    let rel = format!("剧本/ep{number:02}-draft.md");
    let body = format!("## 开场 {{#{scene}}}\n\n地点：未命名\n\n");
    let path = folder.join(&rel);
    atomic_write(&path, body.as_bytes()).map_err(|_| "script".to_string())?;
    let id = store
        .ensure_episode(number, &format!("第 {number} 集"), &rel)
        .map_err(|_| "store".to_string())?;
    Ok((id, body))
}

pub(super) fn save_script(
    folder: &Path,
    script_rel: &str,
    text: &str,
    base_hash: &str,
) -> Result<(), String> {
    let path = folder.join(script_rel);
    match save_text(&path, text, base_hash).map_err(|_| "save".to_string())? {
        flowy_creation::TextSave::Stored { .. } => Ok(()),
        flowy_creation::TextSave::Stale { .. } => Err("stale".to_string()),
    }
}

pub(super) fn script_hash(folder: &Path, script_rel: &str) -> String {
    let text = read_script(folder, script_rel);
    content_hash(&text)
}

pub(super) fn read_script(folder: &Path, script_rel: &str) -> String {
    fs::read_to_string(folder.join(script_rel)).unwrap_or_default()
}

pub(super) fn enqueue_image(
    store: &ProductionStore,
    bible_id: &str,
    model: &str,
    style_id: &str,
    size: &str,
) -> Result<(), String> {
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let asset = assets
        .into_iter()
        .find(|asset| asset.bible_id == bible_id)
        .ok_or_else(|| "asset".to_string())?;
    let style = style_presets()
        .iter()
        .find(|preset| preset.id == style_id)
        .map_or("", |preset| preset.prompt);
    let markdown = store
        .read_rel(&asset.file_rel)
        .map_or(String::new(), |bytes| {
            String::from_utf8_lossy(&bytes).into_owned()
        });
    let prompt = image_prompt(&asset.kind, &asset.name, &markdown, style);
    let payload = json!({
        "model": model,
        "prompt": prompt,
        "size": size
    })
    .to_string();
    store
        .enqueue_payload("image", None, None, Some(bible_id), &payload, false)
        .map_err(store_message)?;
    Ok(())
}

pub(super) fn enqueue_styling_image(
    store: &ProductionStore,
    bible_id: &str,
    styling_id: &str,
    model: &str,
    style_id: &str,
    size: &str,
) -> Result<(), String> {
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let asset = assets
        .iter()
        .find(|asset| asset.bible_id == bible_id)
        .ok_or_else(|| "asset".to_string())?;
    let styling = store
        .stylings(bible_id)
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|row| row.id == styling_id)
        .ok_or_else(|| "asset".to_string())?;
    let style = style_presets()
        .iter()
        .find(|preset| preset.id == style_id)
        .map_or("", |preset| preset.prompt);
    let markdown = store
        .read_rel(&asset.file_rel)
        .map_or(String::new(), |bytes| {
            String::from_utf8_lossy(&bytes).into_owned()
        });
    let look = visual_notes(&markdown);
    let mut prompt = format!(
        "{style} 角色「{}」造型卡「{}」。五官、年龄感和体态保持默认样貌：{look}。发型、服装、妆面与配饰采用：{}。同一张设定图里放正面特写，以及正面、侧面、背面的全身。不要换脸，不要多个人。",
        asset.name, styling.name, styling.styling
    );
    if asset.image_rel.is_some() {
        prompt = format!(
            "严格保持参考设定图中的五官、骨相、年龄感和体态，只替换发型、服装、妆面与配饰。{prompt}"
        );
    }
    let mut images = Vec::new();
    if let Some(rel) = asset.image_rel.clone() {
        images.push(json!({
            "kind": "character",
            "role": "reference_image",
            "rel": rel,
            "name": asset.name
        }));
    }
    let payload = json!({
        "model": model,
        "prompt": prompt,
        "size": size,
        "styling_id": styling_id,
        "images": images
    })
    .to_string();
    store
        .enqueue_payload("image", None, None, Some(bible_id), &payload, false)
        .map_err(store_message)?;
    Ok(())
}

pub(super) fn upload_image(
    store: &ProductionStore,
    bible_id: &str,
    source: &Path,
) -> Result<(), String> {
    let bytes = fs::read(source).map_err(|_| "upload".to_string())?;
    let extension = source
        .extension()
        .and_then(|text| text.to_str())
        .unwrap_or("png");
    store
        .record_asset_bytes(bible_id, &bytes, extension)
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn enqueue_video(
    store: &ProductionStore,
    episode_id: &str,
    segment_id: &str,
    model: &str,
    aspect: &str,
    resolution: &str,
    force: bool,
) -> Result<(), String> {
    if !force
        && let Some(task) = failed_video_task(store, segment_id)
        && recover_task(store, &task.id).is_ok()
    {
        return Ok(());
    }
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let caps = video_caps(model);
    let mut images = Vec::new();
    if segment.join_mode == "continue"
        && let Some(poster) =
            previous_poster(store, episode_id, segment.segment_number)
    {
        images.push(json!({
            "kind": "frame",
            "role": "first_frame",
            "rel": poster,
            "name": ""
        }));
    }
    if images.is_empty() || !caps.first_last_excludes_reference {
        for asset in shot_reference_assets(store, &segment, &assets) {
            let Some(rel) = asset.image_rel.clone() else {
                continue;
            };
            images.push(json!({
                "kind": asset.kind,
                "role": "reference_image",
                "rel": rel,
                "name": asset.name
            }));
        }
    }
    images.sort_by_key(|image| {
        kind_rank(image.get("kind").and_then(Value::as_str))
    });
    images.truncate(caps.max_images);
    if segment.video_prompt.trim().is_empty() && images.is_empty() {
        return Err("need_ref".to_string());
    }
    let slots: Vec<MentionSlot> = images
        .iter()
        .enumerate()
        .filter_map(|(index, image)| {
            let name = image.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            let name = name.to_string();
            let ordinal = u32::try_from(index.saturating_add(1)).ok()?;
            Some(MentionSlot { name, ordinal })
        })
        .collect();
    let mut prompt = bind_mentions(&segment.video_prompt, &slots);
    let voices = store.voices().map_err(|_| "store".to_string())?;
    let bound = store
        .bind_rows(segment_id)
        .map_err(|_| "store".to_string())?;
    let (voiced, audios) = resolve_voice_mentions(
        &prompt,
        &assets,
        &voices,
        &bound,
        caps.max_audios,
    )?;
    prompt = voiced;
    if segment.join_mode == "continue" {
        prompt.push_str(
            "\nContinue the previous shot: same faces, wardrobe, and light.",
        );
    }
    let duration = fit_duration(
        model,
        u32::try_from(segment.duration_secs).unwrap_or(caps.duration_min),
    );
    let payload = json!({
        "model": model,
        "prompt": prompt,
        "duration": duration,
        "aspect_ratio": aspect,
        "resolution": fit_resolution(model, resolution),
        "generate_audio": true,
        "return_last_frame": segment.join_mode == "continue",
        "images": images,
        "audios": audios
    })
    .to_string();
    store
        .enqueue_payload(
            "video",
            Some(episode_id),
            Some(segment_id),
            None,
            &payload,
            force,
        )
        .map_err(store_message)?;
    Ok(())
}

pub(super) fn enqueue_batch(
    store: &ProductionStore,
    episode_id: &str,
    model: &str,
    aspect: &str,
    resolution: &str,
    selected: &[String],
) -> Result<usize, String> {
    let segments = store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?;
    let mut count = 0_usize;
    for segment in segments {
        if !selected.is_empty() && !selected.iter().any(|id| id == &segment.id)
        {
            continue;
        }
        if store
            .primary_take(&segment.id)
            .map_err(|_| "store".to_string())?
            .is_some()
        {
            continue;
        }
        enqueue_video(
            store,
            episode_id,
            &segment.id,
            model,
            aspect,
            resolution,
            false,
        )?;
        count = count.saturating_add(1);
    }
    Ok(count)
}

pub(super) fn recover_task(
    store: &ProductionStore,
    task_id: &str,
) -> Result<(), String> {
    let task = store.task(task_id).map_err(|_| "task".to_string())?;
    if task.fault == Some(TaskFault::SubmissionUnknown) {
        return Err("unknown".to_string());
    }
    if task.result_url.is_some() {
        store
            .requeue_download(task_id)
            .map_err(|_| "task".to_string())?;
        return Ok(());
    }
    if let Some(upstream_id) = task.upstream_id {
        store
            .note_upstream(task_id, upstream_id)
            .map_err(|_| "task".to_string())?;
        return Ok(());
    }
    Err("task".to_string())
}

pub(super) fn force_task(
    store: &ProductionStore,
    task_id: &str,
    model: &str,
    aspect: &str,
    resolution: &str,
) -> Result<(), String> {
    let task = store.task(task_id).map_err(|_| "task".to_string())?;
    if task.kind == "video" {
        let Some(segment_id) = task.segment_id else {
            return Err("task".to_string());
        };
        let Some(episode_id) = task.episode_id else {
            return Err("task".to_string());
        };
        return enqueue_video(
            store,
            &episode_id,
            &segment_id,
            model,
            aspect,
            resolution,
            true,
        );
    }
    store
        .enqueue_payload(
            &task.kind,
            task.episode_id.as_deref(),
            task.segment_id.as_deref(),
            task.bible_id.as_deref(),
            &task.payload_json,
            true,
        )
        .map_err(store_message)?;
    Ok(())
}

pub(super) fn cancel(
    catalog: &Path,
    folder: &Path,
    opus_id: &str,
    task_id: &str,
) {
    let Ok(store) = open_store(catalog, opus_id, folder) else {
        return;
    };
    if let Some(token) = session_token(catalog) {
        let port = flowy_media_jobs::HttpPort::new(token);
        let _ = cancel_task(&store, &port, task_id);
        return;
    }
    let _ = store.fail_task(task_id, TaskFault::Interrupted, "cancelled");
}

pub(super) fn queue_film(
    store: &ProductionStore,
    episode_id: &str,
    burn: bool,
    selected: &[String],
) -> Result<(), String> {
    let segments = store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?;
    let mut ids = Vec::new();
    for segment in segments {
        if !selected.iter().any(|id| id == &segment.id) {
            continue;
        }
        if store.primary_take(&segment.id).ok().flatten().is_some() {
            ids.push(segment.id);
        }
    }
    if ids.is_empty() {
        return Err("export".to_string());
    }
    store
        .queue_export(episode_id, &json!(ids).to_string(), burn)
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn missing_ffmpeg(catalog: &Path) -> bool {
    ffmpeg_binary(catalog).is_none()
}

pub(super) fn project_cards(
    entries: &[OpusLibraryEntry],
    catalog: &Path,
) -> Vec<flowy_create::ProjectCard> {
    entries
        .iter()
        .filter(|entry| entry.creation_listed)
        .map(|entry| {
            let summary = store_summary(catalog, &entry.opus_id, &entry.folder);
            flowy_create::ProjectCard {
                id: entry.opus_id.clone().into(),
                title: entry.title.clone().into(),
                aspect: summary.aspect.into(),
                style: summary.style.into(),
                status: summary.status.into(),
                episodes: summary.episodes.into(),
                cover: summary.cover,
                progress: summary.progress.into(),
                updated: stamp_label(entry.updated_unix_ms).into(),
            }
        })
        .collect()
}

struct StoreSummary {
    aspect: String,
    style: String,
    status: String,
    episodes: String,
    cover: String,
    progress: String,
}

fn store_summary(catalog: &Path, opus_id: &str, folder: &str) -> StoreSummary {
    let Ok(store) = open_store(catalog, opus_id, Path::new(folder)) else {
        return StoreSummary {
            aspect: "9:16".into(),
            style: "ink".into(),
            status: "draft".into(),
            episodes: "0".into(),
            cover: String::new(),
            progress: String::new(),
        };
    };
    let project = store.project().ok().flatten();
    let episodes = store.episodes().unwrap_or_default();
    let (ready, total) = shot_progress(&store, &episodes);
    StoreSummary {
        aspect: project
            .as_ref()
            .map_or_else(|| "9:16".to_string(), |row| row.aspect_ratio.clone()),
        style: project
            .as_ref()
            .map_or_else(|| "ink".to_string(), |row| row.style_id.clone()),
        status: project
            .as_ref()
            .map_or_else(|| "draft".to_string(), |row| row.status.clone()),
        episodes: episodes.len().to_string(),
        cover: project_cover(&store, folder, &episodes),
        progress: if total == 0 {
            String::new()
        } else {
            format!("{ready}/{total}")
        },
    }
}

fn shot_progress(
    store: &ProductionStore,
    episodes: &[EpisodeRow],
) -> (usize, usize) {
    let mut ready = 0usize;
    let mut total = 0usize;
    for episode in episodes {
        let segments = store.segments(&episode.id).unwrap_or_default();
        total = total.saturating_add(segments.len());
        for segment in segments {
            if store.primary_take(&segment.id).ok().flatten().is_some() {
                ready = ready.saturating_add(1);
            }
        }
    }
    (ready, total)
}

fn project_cover(
    store: &ProductionStore,
    folder: &str,
    episodes: &[EpisodeRow],
) -> String {
    for episode in episodes.iter().rev() {
        if let Some(rel) = film_poster(store, &episode.id) {
            return Path::new(folder).join(rel).to_string_lossy().into_owned();
        }
    }
    for episode in episodes {
        if let Some(rel) = episode_poster_rel(store, &episode.id) {
            return Path::new(folder).join(rel).to_string_lossy().into_owned();
        }
    }
    store
        .assets()
        .unwrap_or_default()
        .into_iter()
        .find_map(|asset| asset.image_rel)
        .map_or_default(|rel| {
            Path::new(folder).join(rel).to_string_lossy().into_owned()
        })
}

fn episode_poster_rel(
    store: &ProductionStore,
    episode_id: &str,
) -> Option<String> {
    if let Some(rel) = film_poster(store, episode_id) {
        return Some(rel);
    }
    let segments = store.segments(episode_id).ok()?;
    for segment in segments {
        if let Some(take) = store.primary_take(&segment.id).ok().flatten()
            && let Some(rel) = take_poster(store, &take)
        {
            return Some(rel);
        }
    }
    None
}

fn episode_film_rel(
    store: &ProductionStore,
    episode_id: &str,
) -> Option<String> {
    let films = store.films(episode_id).ok()?;
    films.into_iter().rev().find_map(|film| {
        let rel = film.film_rel.filter(|rel| !rel.is_empty())?;
        store
            .absolute_rel(&rel)
            .filter(|path| fs::is_file(path))
            .map(|_| rel)
    })
}

fn episode_video_rel(
    store: &ProductionStore,
    episode_id: &str,
) -> Option<String> {
    if let Some(rel) = episode_film_rel(store, episode_id) {
        return Some(rel);
    }
    let segments = store.segments(episode_id).ok()?;
    for segment in segments.into_iter().rev() {
        let Some(take) = store.primary_take(&segment.id).ok().flatten() else {
            continue;
        };
        if take.rel_path.is_empty() {
            continue;
        }
        if store
            .absolute_rel(&take.rel_path)
            .is_some_and(|path| fs::is_file(&path))
        {
            return Some(take.rel_path);
        }
    }
    None
}

fn film_poster(store: &ProductionStore, episode_id: &str) -> Option<String> {
    let films = store.films(episode_id).ok()?;
    for film in films.into_iter().rev() {
        let Some(rel) = film.film_rel.filter(|rel| !rel.is_empty()) else {
            continue;
        };
        let guess = format!("{rel}.jpg");
        if store
            .absolute_rel(&guess)
            .is_some_and(|path| fs::is_file(&path))
        {
            return Some(guess);
        }
    }
    None
}

fn stamp_label(unix_ms: u64) -> String {
    let secs = unix_ms / 1000;
    let days = secs / 86_400;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn civil_from_days(days: u64) -> (i32, u32, u32) {
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    let year = y + i64::from(m <= 2);
    (
        i32::try_from(year).unwrap_or(1970),
        u32::try_from(m).unwrap_or(1),
        u32::try_from(d).unwrap_or(1),
    )
}

pub(super) fn episode_cards(
    store: &ProductionStore,
) -> Vec<flowy_create::EpisodeCard> {
    let mut episodes = store.episodes().unwrap_or_default();
    episodes.sort_by(|left, right| {
        episode_rank(store, left)
            .cmp(&episode_rank(store, right))
            .then(left.episode_number.cmp(&right.episode_number))
    });
    episodes
        .into_iter()
        .map(|episode| {
            let script = manuscript_text(store, &episode.script_rel);
            let detail = script
                .as_deref()
                .and_then(prose_preview)
                .unwrap_or_else(|| episode.script_rel.clone());
            let poster =
                episode_poster_rel(store, &episode.id).map_or_default(|rel| {
                    store.absolute_rel(&rel).map_or_default(|path| {
                        path.to_string_lossy().into_owned()
                    })
                });
            let segments = store.segments(&episode.id).unwrap_or_default();
            let ready = segments
                .iter()
                .filter(|segment| {
                    store.primary_take(&segment.id).ok().flatten().is_some()
                })
                .count();
            let status = if !segments.is_empty() && ready == segments.len() {
                "ready"
            } else if script.as_deref().is_some_and(manuscript_is_usable) {
                "active"
            } else {
                "draft"
            };
            let video_rel = episode_video_rel(store, &episode.id);
            flowy_create::EpisodeCard {
                id: episode.id.into(),
                title: episode.title.into(),
                detail: detail.into(),
                poster,
                video_rel,
                progress: if segments.is_empty() {
                    String::new().into()
                } else {
                    format!("{ready}/{}", segments.len()).into()
                },
                status: status.into(),
            }
        })
        .collect()
}

fn episode_rank(store: &ProductionStore, episode: &EpisodeRow) -> u8 {
    if manuscript_text(store, &episode.script_rel)
        .is_some_and(|text| manuscript_is_usable(&text))
    {
        return 0;
    }
    if store
        .segments(&episode.id)
        .is_ok_and(|rows| !rows.is_empty())
    {
        return 1;
    }
    2
}

fn manuscript_text(store: &ProductionStore, rel: &str) -> Option<String> {
    let bytes = store.read_rel(rel).ok()?;
    String::from_utf8(bytes).ok()
}

pub(super) fn asset_cards(
    store: &ProductionStore,
) -> Vec<flowy_create::AssetCard> {
    let tasks = store.open_tasks().unwrap_or_default();
    store
        .assets()
        .unwrap_or_default()
        .into_iter()
        .map(|asset| {
            let task = tasks.iter().rev().find(|task| {
                task.bible_id.as_deref() == Some(asset.bible_id.as_str())
            });
            let generating = task.is_some_and(|task| {
                task.stage != TaskStage::Failed
                    && task.stage != TaskStage::Completed
            });
            let state = if generating {
                task.map_or("waiting", |task| task.stage.as_str())
            } else if asset.image_rel.is_some() {
                "ready"
            } else if task.is_some_and(|task| task.stage == TaskStage::Failed) {
                "failed"
            } else {
                "waiting"
            };
            let markdown =
                manuscript_text(store, &asset.file_rel).unwrap_or_default();
            let error = task
                .filter(|task| task.stage == TaskStage::Failed)
                .and_then(|task| task.error_text.clone())
                .unwrap_or_default();
            let stylings = store
                .stylings(&asset.bible_id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| styling_card(&tasks, row))
                .collect();
            let voice_rel = store.voices().ok().and_then(|voices| {
                voices
                    .into_iter()
                    .find(|voice| voice.bible_id == asset.bible_id)
                    .map(|voice| voice.rel_path)
            });
            let (notes, look) = asset_note_parts(&asset.kind, &markdown);
            flowy_create::AssetCard {
                id: asset.bible_id.into(),
                kind: asset.kind.into(),
                name: asset.name.into(),
                image_rel: asset.image_rel,
                state: state.into(),
                picture_prompt: stored_picture(&markdown)
                    .unwrap_or_default()
                    .into(),
                appearance: clip_text(&notes, 48).into(),
                notes: notes.into(),
                look: look.into(),
                error: error.into(),
                stylings,
                voice_rel,
            }
        })
        .collect()
}

pub(super) fn segment_cards(
    store: &ProductionStore,
    episode_id: &str,
) -> Vec<flowy_create::SegmentCard> {
    let Ok(segments) = store.segments(episode_id) else {
        return Vec::new();
    };
    segments
        .into_iter()
        .map(|segment| {
            let takes = store.takes(&segment.id).unwrap_or_default();
            let state = segment_state(store, &segment.id);
            let error = segment_error(store, &segment.id);
            let binds = shot_binds(store, &segment);
            let mentions = binds.iter().map(|bind| bind.name.clone()).collect();
            flowy_create::SegmentCard {
                id: segment.id.into(),
                title: segment.title.into(),
                prompt: segment.video_prompt.into(),
                story: segment.description.into(),
                mood: segment.atmosphere.into(),
                duration: segment.duration_secs.to_string().into(),
                state: state.into(),
                join: segment.join_mode.into(),
                error: error.into(),
                mentions,
                binds,
                takes: takes
                    .into_iter()
                    .map(|take| {
                        let poster_rel = take_poster(store, &take);
                        flowy_create::TakeCard {
                            id: take.id.into(),
                            label: take.rel_path.clone().into(),
                            primary: take.is_primary,
                            poster_rel,
                            media_rel: take.rel_path,
                        }
                    })
                    .collect(),
            }
        })
        .collect()
}

pub(super) fn film_cards(
    store: &ProductionStore,
    episode_id: &str,
) -> Vec<flowy_create::FilmCard> {
    store
        .films(episode_id)
        .unwrap_or_default()
        .into_iter()
        .map(|film| {
            let rel = film.film_rel.clone().unwrap_or_default();
            let poster_rel = film_poster_for_rel(store, &rel);
            flowy_create::FilmCard {
                id: film.id.into(),
                rel: rel.into(),
                status: film.status.into(),
                poster_rel,
            }
        })
        .collect()
}

fn segment_state(store: &ProductionStore, segment_id: &str) -> String {
    let tasks = store.open_tasks().unwrap_or_default();
    if let Some(task) = tasks
        .iter()
        .rev()
        .find(|task| task.segment_id.as_deref() == Some(segment_id))
    {
        if task.stage == TaskStage::Failed {
            return "failed".to_string();
        }
        if task.stage != TaskStage::Completed {
            return task.stage.as_str().to_string();
        }
    }
    if store.primary_take(segment_id).ok().flatten().is_some() {
        "ready".to_string()
    } else {
        "waiting".to_string()
    }
}

fn segment_error(store: &ProductionStore, segment_id: &str) -> String {
    store
        .open_tasks()
        .unwrap_or_default()
        .into_iter()
        .rev()
        .find(|task| {
            task.segment_id.as_deref() == Some(segment_id)
                && task.stage == TaskStage::Failed
        })
        .and_then(|task| task.error_text)
        .unwrap_or_default()
}

pub(super) fn task_cards(
    store: &ProductionStore,
) -> Vec<flowy_create::TaskCard> {
    let assets = store.assets().unwrap_or_default();
    store
        .open_tasks()
        .unwrap_or_default()
        .into_iter()
        .map(|task| {
            let title = work_title(store, &assets, &task);
            let prompt = payload_prompt(&task.payload_json);
            flowy_create::TaskCard {
                id: task.id.into(),
                title: title.into(),
                kind: task.kind.clone().into(),
                stage: task.stage.as_str().into(),
                error: task.error_text.clone().unwrap_or_default().into(),
                prompt_preview: clip_text(&prompt, 80).into(),
                asset_id: task.bible_id.clone().unwrap_or_default().into(),
                segment_id: task.segment_id.clone().unwrap_or_default().into(),
                can_recover: task.result_url.is_some()
                    || task.upstream_id.is_some(),
                can_force: task.fault == Some(TaskFault::SubmissionUnknown)
                    || task.fault == Some(TaskFault::GenerationFailed),
                can_cancel: matches!(
                    task.stage,
                    TaskStage::Queued
                        | TaskStage::Submitting
                        | TaskStage::Polling
                ),
            }
        })
        .collect()
}

fn work_title(
    store: &ProductionStore,
    assets: &[flowy_production::AssetRow],
    task: &TaskRow,
) -> String {
    if let Some(bible_id) = task.bible_id.as_deref()
        && let Some(asset) =
            assets.iter().find(|asset| asset.bible_id == bible_id)
    {
        return asset.name.clone();
    }
    if let Some(segment_id) = task.segment_id.as_deref() {
        for episode in store.episodes().unwrap_or_default() {
            if let Ok(segments) = store.segments(&episode.id)
                && let Some(segment) =
                    segments.into_iter().find(|row| row.id == segment_id)
            {
                return segment.title;
            }
        }
    }
    String::new()
}

fn payload_prompt(json: &str) -> String {
    serde_json::from_str::<Value>(json)
        .ok()
        .and_then(|value| {
            value
                .get("prompt")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn clip_text(text: &str, limit: usize) -> String {
    let trimmed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = trimmed.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

pub(super) fn insert_mention(
    store: &ProductionStore,
    segment_id: &str,
    name: &str,
) -> Result<(), String> {
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    if !segment.video_prompt.contains(&format!("@{name}")) {
        let prompt = format!("{} @{name}", segment.video_prompt.trim());
        store
            .update_video_prompt(segment_id, &prompt)
            .map_err(|_| "store".to_string())?;
    }
    if let Some(asset) = store
        .assets()
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|asset| asset.name == name)
    {
        bind_asset(store, segment_id, &asset)?;
    }
    Ok(())
}

pub(super) fn toggle_bind(
    store: &ProductionStore,
    segment_id: &str,
    bible_id: &str,
) -> Result<(), String> {
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let asset = assets
        .iter()
        .find(|asset| asset.bible_id == bible_id)
        .ok_or_else(|| "store".to_string())?;
    let bound = store
        .bind_rows(segment_id)
        .map_err(|_| "store".to_string())?
        .iter()
        .any(|row| row.bible_id == bible_id);
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    let scene_bound = asset.kind == "scene"
        && segment.scene_bible_id.as_deref() == Some(bible_id);
    if bound || scene_bound {
        store
            .unbind_segment(segment_id, bible_id)
            .map_err(|_| "store".to_string())?;
        if asset.kind == "scene" {
            store
                .set_scene_bible_id(segment_id, None)
                .map_err(|_| "store".to_string())?;
        }
        return Ok(());
    }
    bind_asset(store, segment_id, asset)
}

pub(super) fn sync_mentions(
    store: &ProductionStore,
    segment_id: &str,
) -> Result<(), String> {
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let bound = store
        .bind_rows(segment_id)
        .map_err(|_| "store".to_string())?;
    for asset in assets {
        if bound.iter().any(|row| row.bible_id == asset.bible_id) {
            continue;
        }
        if asset_mentioned(&segment.video_prompt, &segment.description, &asset)
        {
            bind_asset(store, segment_id, &asset)?;
        }
    }
    Ok(())
}

fn bind_asset(
    store: &ProductionStore,
    segment_id: &str,
    asset: &AssetRow,
) -> Result<(), String> {
    if asset.kind == "scene" {
        store
            .unbind_kind(segment_id, "scene")
            .map_err(|_| "store".to_string())?;
        store
            .set_scene_bible_id(segment_id, Some(&asset.bible_id))
            .map_err(|_| "store".to_string())?;
    }
    store
        .bind_segment(segment_id, &asset.bible_id, &asset.kind)
        .map_err(|_| "store".to_string())
}

fn shot_binds(
    store: &ProductionStore,
    segment: &flowy_production::SegmentRow,
) -> Vec<flowy_create::ShotBind> {
    let assets = store.assets().unwrap_or_default();
    let mut rows = store.bind_rows(&segment.id).unwrap_or_default();
    if let Some(scene_id) = segment.scene_bible_id.as_deref()
        && !rows.iter().any(|row| row.bible_id == scene_id)
        && let Some(asset) =
            assets.iter().find(|asset| asset.bible_id == scene_id)
    {
        rows.push(flowy_production::BindRow {
            bible_id: asset.bible_id.clone(),
            name: asset.name.clone(),
            kind: asset.kind.clone(),
        });
    }
    let mut binds: Vec<flowy_create::ShotBind> = rows
        .into_iter()
        .filter_map(|row| {
            let asset =
                assets.iter().find(|asset| asset.bible_id == row.bible_id)?;
            let picks = store.shot_stylings(&segment.id).unwrap_or_default();
            let styling_id = picks
                .iter()
                .find(|(bible_id, _)| bible_id == &asset.bible_id)
                .map(|(_, styling_id)| styling_id.clone());
            let stylings = store
                .stylings(&asset.bible_id)
                .unwrap_or_default()
                .into_iter()
                .map(|row| flowy_create::StylingCard {
                    id: row.id.clone().into(),
                    name: row.name.into(),
                    styling: row.styling.into(),
                    image_rel: row.image_rel.clone(),
                    state: if row.image_rel.is_some() {
                        "ready".into()
                    } else {
                        "waiting".into()
                    },
                })
                .collect::<Vec<_>>();
            let image_rel = styling_id
                .as_deref()
                .and_then(|id| {
                    stylings
                        .iter()
                        .find(|card| card.id.as_ref() == id)
                        .and_then(|card| card.image_rel.clone())
                })
                .or_else(|| asset.image_rel.clone());
            Some(flowy_create::ShotBind {
                id: asset.bible_id.clone().into(),
                kind: asset.kind.clone().into(),
                name: asset.name.clone().into(),
                image_rel,
                styling_id: styling_id.map(Into::into),
                stylings,
            })
        })
        .collect();
    binds.sort_by_key(|bind| kind_rank(Some(bind.kind.as_ref())));
    binds
}

fn shot_reference_assets(
    store: &ProductionStore,
    segment: &flowy_production::SegmentRow,
    assets: &[AssetRow],
) -> Vec<AssetRow> {
    let binds = store.bind_rows(&segment.id).unwrap_or_default();
    let picks = store.shot_stylings(&segment.id).unwrap_or_default();
    let mut chosen: Vec<AssetRow> = assets
        .iter()
        .filter(|asset| {
            binds.iter().any(|row| row.bible_id == asset.bible_id)
                || segment.scene_bible_id.as_deref()
                    == Some(asset.bible_id.as_str())
        })
        .cloned()
        .map(|mut asset| {
            if let Some((_, styling_id)) = picks
                .iter()
                .find(|(bible_id, _)| bible_id == &asset.bible_id)
                && let Ok(stylings) = store.stylings(&asset.bible_id)
                && let Some(styling) =
                    stylings.into_iter().find(|row| row.id == *styling_id)
            {
                asset.image_rel = styling.image_rel;
            }
            asset
        })
        .collect();
    chosen.sort_by_key(|asset| kind_rank(Some(asset.kind.as_str())));
    chosen
}

fn asset_mentioned(prompt: &str, story: &str, asset: &AssetRow) -> bool {
    prompt.contains(&format!("@{}", asset.name))
        || (asset.name.chars().count() >= 2 && story.contains(&asset.name))
}

pub(super) fn set_status(
    store: &ProductionStore,
    status: &str,
) -> Result<(), String> {
    let mut project = store
        .project()
        .map_err(|_| "store".to_string())?
        .ok_or_else(|| "store".to_string())?;
    project.status = status.to_string();
    store
        .save_project(&project)
        .map_err(|_| "store".to_string())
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

fn previous_poster(
    store: &ProductionStore,
    episode_id: &str,
    number: i64,
) -> Option<String> {
    let previous = store
        .segments(episode_id)
        .ok()?
        .into_iter()
        .filter(|row| row.segment_number < number)
        .max_by_key(|row| row.segment_number)?;
    store
        .primary_take(&previous.id)
        .ok()
        .flatten()
        .and_then(|take| take_poster(store, &take))
}

fn film_poster_for_rel(store: &ProductionStore, rel: &str) -> Option<String> {
    if rel.is_empty() {
        return None;
    }
    let guess = format!("{rel}.jpg");
    store
        .absolute_rel(&guess)
        .filter(|path| fs::is_file(path))
        .map(|_| guess)
}

fn take_poster(store: &ProductionStore, take: &TakeRow) -> Option<String> {
    if let Some(rel) = take
        .poster_rel
        .as_deref()
        .map(str::trim)
        .filter(|rel| !rel.is_empty())
        && store
            .absolute_rel(rel)
            .is_some_and(|path| fs::is_file(&path))
    {
        return Some(rel.to_string());
    }
    let guess = format!("{}.jpg", take.rel_path);
    store
        .absolute_rel(&guess)
        .filter(|path| fs::is_file(path))
        .map(|_| guess)
}

fn store_message(error: StoreError) -> String {
    match error {
        StoreError::UnknownSubmit => "unknown_submit".to_string(),
        _ => "store".to_string(),
    }
}

pub(super) fn playable(folder: &Path, rel: &str) -> Option<PathBuf> {
    let path = folder.join(rel);
    if !flowy_core::fs::is_file(&path) {
        return None;
    }
    if studio_media(&path)
        || flowy_core::file_kind::can_open_with_default_app(
            &path.to_string_lossy(),
        )
    {
        Some(path)
    } else {
        None
    }
}

fn studio_media(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("mp4")
                || ext.eq_ignore_ascii_case("mov")
                || ext.eq_ignore_ascii_case("webm")
                || ext.eq_ignore_ascii_case("wav")
                || ext.eq_ignore_ascii_case("mp3")
                || ext.eq_ignore_ascii_case("m4a")
                || ext.eq_ignore_ascii_case("aac")
                || ext.eq_ignore_ascii_case("srt")
                || ext.eq_ignore_ascii_case("ass")
        })
}

fn styling_card(
    tasks: &[TaskRow],
    row: StylingRow,
) -> flowy_create::StylingCard {
    let busy = tasks.iter().rev().any(|task| {
        task.kind == "image"
            && task.bible_id.as_deref() == Some(row.bible_id.as_str())
            && task.stage != TaskStage::Failed
            && task.stage != TaskStage::Completed
            && task.stage != TaskStage::Dismissed
            && payload_styling(&task.payload_json).as_deref()
                == Some(row.id.as_str())
    });
    let failed = tasks.iter().rev().any(|task| {
        task.stage == TaskStage::Failed
            && payload_styling(&task.payload_json).as_deref()
                == Some(row.id.as_str())
    });
    let state = if busy {
        "running"
    } else if row.image_rel.is_some() {
        "ready"
    } else if failed {
        "failed"
    } else {
        "waiting"
    };
    flowy_create::StylingCard {
        id: row.id.into(),
        name: row.name.into(),
        styling: row.styling.into(),
        image_rel: row.image_rel,
        state: state.into(),
    }
}

fn payload_styling(json: &str) -> Option<String> {
    serde_json::from_str::<Value>(json).ok().and_then(|value| {
        value
            .get("styling_id")
            .and_then(Value::as_str)
            .map(str::to_string)
    })
}

fn resolve_voice_mentions(
    prompt: &str,
    assets: &[AssetRow],
    voices: &[flowy_production::VoiceRow],
    bound: &[flowy_production::BindRow],
    limit: usize,
) -> Result<(String, Vec<Value>), String> {
    if !prompt.contains('#') || limit == 0 {
        return Ok((prompt.to_string(), Vec::new()));
    }
    let mut names: Vec<&str> = assets
        .iter()
        .filter(|asset| asset.kind == "character")
        .map(|asset| asset.name.as_str())
        .collect();
    names.sort_by_key(|name| std::cmp::Reverse(name.chars().count()));
    let mut result = String::new();
    let mut audios = Vec::new();
    let chars: Vec<char> = prompt.chars().collect();
    let mut index = 0_usize;
    while index < chars.len() {
        if chars[index] != '#' {
            result.push(chars[index]);
            index = index.saturating_add(1);
            continue;
        }
        let tail: String = chars.iter().skip(index).collect();
        let Some(name) = names
            .iter()
            .copied()
            .find(|name| tail.starts_with(&format!("#{name}")))
        else {
            result.push('#');
            index = index.saturating_add(1);
            continue;
        };
        let asset = assets
            .iter()
            .find(|asset| asset.kind == "character" && asset.name == name)
            .ok_or_else(|| "voice".to_string())?;
        if !bound.iter().any(|row| row.bible_id == asset.bible_id) {
            return Err("voice".to_string());
        }
        let rel = voices
            .iter()
            .find(|voice| voice.bible_id == asset.bible_id)
            .map(|voice| voice.rel_path.clone())
            .ok_or_else(|| "voice".to_string())?;
        let slot = if let Some(found) =
            audios.iter().position(|item: &Value| {
                item.get("rel").and_then(Value::as_str) == Some(rel.as_str())
            }) {
            found
        } else {
            if audios.len() >= limit {
                return Err("voice".to_string());
            }
            audios.push(json!({
                "rel": rel,
                "name": name
            }));
            audios.len().saturating_sub(1)
        };
        let _ =
            write!(result, "{name}（音色参考音频{}）", slot.saturating_add(1));
        index = index.saturating_add(name.chars().count().saturating_add(1));
        let rest: String = chars.iter().skip(index).collect();
        if rest.starts_with("音色") {
            index = index.saturating_add(2);
        }
    }
    Ok((result, audios))
}

pub(super) fn raw_rel(script_rel: &str) -> String {
    let stem = Path::new(script_rel)
        .file_stem()
        .and_then(|text| text.to_str())
        .unwrap_or("episode");
    let stem = stem.trim_end_matches("-screen").trim_end_matches("-draft");
    format!("剧本/{stem}-raw.md")
}

pub(super) fn save_raw(
    store: &ProductionStore,
    folder: &Path,
    episode_id: &str,
    script_rel: &str,
    source_rel: Option<&str>,
    text: &str,
) -> Result<String, String> {
    let rel = source_rel
        .filter(|rel| !rel.is_empty())
        .map_or_else(|| raw_rel(script_rel), str::to_string);
    atomic_write(&folder.join(&rel), text.as_bytes())
        .map_err(|_| "save".to_string())?;
    store
        .point_source(episode_id, &rel)
        .map_err(|_| "store".to_string())?;
    Ok(rel)
}

pub(super) fn skip_rewrite(
    store: &ProductionStore,
    folder: &Path,
    episode_id: &str,
    script_rel: &str,
    raw: &str,
) -> Result<(), String> {
    if raw.trim().is_empty() {
        return Err("script".to_string());
    }
    save_script(folder, script_rel, raw, &script_hash(folder, script_rel))?;
    store
        .save_snapshot(episode_id, "script", raw)
        .map_err(|_| "store".to_string())?;
    let _ = store.prune_snapshots(episode_id, "script", 10);
    Ok(())
}

pub(super) fn upload_voice(
    store: &ProductionStore,
    bible_id: &str,
    source: &Path,
) -> Result<(), String> {
    let bytes = fs::read(source).map_err(|_| "upload".to_string())?;
    if bytes.is_empty() || bytes.len() > 20 * 1024 * 1024 {
        return Err("upload".to_string());
    }
    let extension = source
        .extension()
        .and_then(|text| text.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(extension.as_str(), "mp3" | "wav" | "m4a" | "aac") {
        return Err("upload".to_string());
    }
    store
        .record_voice_bytes(bible_id, &bytes, &extension)
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn add_asset(
    store: &ProductionStore,
    kind: &str,
    name: &str,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("asset".to_string());
    }
    let kind = match kind {
        "scene" | "prop" | "character" => kind,
        _ => "character",
    };
    let rel = bible_rel(kind, name);
    let id = store
        .upsert_bible(kind, name, &rel)
        .map_err(|_| "store".to_string())?;
    let body = match kind {
        "scene" => format!("# {name}\n\n空间：\n\n光影：\n"),
        "prop" => format!("# {name}\n\n类型：\n\n外观：\n"),
        _ => format!("# {name}\n\n定位：\n\n样貌：\n\n妆造：\n"),
    };
    store
        .write_rel(&rel, body.as_bytes())
        .map_err(|_| "store".to_string())?;
    Ok(id)
}

fn asset_note_parts(kind: &str, markdown: &str) -> (String, String) {
    match kind {
        "scene" => {
            let space = bible_field(markdown, "空间");
            let light = bible_field(markdown, "光影");
            let notes = if space.is_empty() {
                visual_notes(markdown)
            } else {
                space
            };
            (notes, light)
        }
        "prop" => {
            let look = bible_field(markdown, "外观");
            let notes = if look.is_empty() {
                visual_notes(markdown)
            } else {
                look
            };
            (notes, String::new())
        }
        _ => {
            let appearance = bible_field(markdown, "样貌");
            let styling = bible_field(markdown, "妆造");
            let notes = if appearance.is_empty() {
                visual_notes(markdown)
            } else {
                appearance
            };
            (notes, styling)
        }
    }
}

pub(super) fn save_asset_notes(
    store: &ProductionStore,
    bible_id: &str,
    notes: &str,
    look: &str,
) -> Result<(), String> {
    let asset = store
        .assets()
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|asset| asset.bible_id == bible_id)
        .ok_or_else(|| "asset".to_string())?;
    let previous = manuscript_text(store, &asset.file_rel).unwrap_or_default();
    let picture = stored_picture(&previous);
    let mut body = match asset.kind.as_str() {
        "scene" => format!(
            "# {}\n\n空间：{}\n\n光影：{}\n",
            asset.name,
            notes.trim(),
            look.trim()
        ),
        "prop" => format!("# {}\n\n外观：{}\n", asset.name, notes.trim()),
        _ => format!(
            "# {}\n\n样貌：{}\n\n妆造：{}\n",
            asset.name,
            notes.trim(),
            look.trim()
        ),
    };
    if let Some(prompt) = picture {
        body = write_picture(&body, &prompt);
    }
    store
        .write_rel(&asset.file_rel, body.as_bytes())
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn save_picture_prompt(
    store: &ProductionStore,
    bible_id: &str,
    prompt: &str,
) -> Result<(), String> {
    let asset = store
        .assets()
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|asset| asset.bible_id == bible_id)
        .ok_or_else(|| "asset".to_string())?;
    let previous = manuscript_text(store, &asset.file_rel).unwrap_or_default();
    let next = write_picture(&previous, prompt.trim());
    store
        .write_rel(&asset.file_rel, next.as_bytes())
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn save_styling_look(
    store: &ProductionStore,
    bible_id: &str,
    styling_id: &str,
    look: &str,
) -> Result<(), String> {
    let styling = store
        .stylings(bible_id)
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|row| row.id == styling_id)
        .ok_or_else(|| "asset".to_string())?;
    store
        .upsert_styling(bible_id, &styling.name, look.trim())
        .map_err(|_| "store".to_string())?;
    Ok(())
}

pub(super) fn add_styling(
    store: &ProductionStore,
    bible_id: &str,
    name: &str,
    styling: &str,
) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("asset".to_string());
    }
    store
        .upsert_styling(bible_id, name, styling.trim())
        .map_err(|_| "store".to_string())
}

pub(super) fn insert_voice(
    store: &ProductionStore,
    segment_id: &str,
    name: &str,
) -> Result<(), String> {
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    if !segment.video_prompt.contains(&format!("#{name}")) {
        let prompt = format!("{} #{name}", segment.video_prompt.trim());
        store
            .update_video_prompt(segment_id, &prompt)
            .map_err(|_| "store".to_string())?;
    }
    if let Some(asset) = store
        .assets()
        .map_err(|_| "store".to_string())?
        .into_iter()
        .find(|asset| asset.name == name)
    {
        bind_asset(store, segment_id, &asset)?;
    }
    Ok(())
}

pub(super) fn save_shot(
    store: &ProductionStore,
    segment_id: &str,
    description: &str,
    atmosphere: &str,
    prompt: &str,
    duration: &str,
) -> Result<(), String> {
    store
        .update_shot_text(segment_id, description, atmosphere, prompt)
        .map_err(|_| "store".to_string())?;
    if let Ok(seconds) = duration.trim().parse::<u32>() {
        store
            .update_duration(segment_id, seconds.max(1))
            .map_err(|_| "store".to_string())?;
    }
    Ok(())
}

pub(super) fn snapshot_cards(
    store: &ProductionStore,
    episode_id: &str,
    kind: &str,
) -> Vec<flowy_create::SnapshotCard> {
    store
        .snapshots(episode_id, kind)
        .unwrap_or_default()
        .into_iter()
        .map(|row| {
            let count = row.payload.chars().count();
            flowy_create::SnapshotCard {
                id: row.id.into(),
                kind: row.kind.into(),
                summary: clip_text(&row.payload, 48).into(),
                count: count.to_string().into(),
            }
        })
        .collect()
}

pub(super) fn keep_snapshot(
    store: &ProductionStore,
    episode_id: &str,
    kind: &str,
    payload: &str,
) -> Result<(), String> {
    store
        .save_snapshot(episode_id, kind, payload)
        .map_err(|_| "store".to_string())?;
    store
        .prune_snapshots(episode_id, kind, 10)
        .map_err(|_| "store".to_string())
}

pub(super) fn restore_snapshot(
    store: &ProductionStore,
    folder: &Path,
    episode_id: &str,
    script_rel: &str,
    snapshot_id: &str,
) -> Result<bool, String> {
    let row = store
        .snapshot(snapshot_id)
        .map_err(|_| "store".to_string())?;
    if row.kind == "script" {
        keep_snapshot(
            store,
            episode_id,
            "script",
            &read_script(folder, script_rel),
        )?;
        atomic_write(&folder.join(script_rel), row.payload.as_bytes())
            .map_err(|_| "save".to_string())?;
        return Ok(true);
    }
    if row.kind == "storyboards" {
        keep_snapshot(
            store,
            episode_id,
            "storyboards",
            &board_payload(store, episode_id),
        )?;
        restore_board(store, episode_id, &row.payload)?;
        return Ok(false);
    }
    Err("store".to_string())
}

pub(super) fn board_payload(
    store: &ProductionStore,
    episode_id: &str,
) -> String {
    let segments = store.segments(episode_id).unwrap_or_default();
    let rows: Vec<Value> = segments
        .into_iter()
        .map(|segment| {
            let binds = store.bind_rows(&segment.id).unwrap_or_default();
            json!({
                "title": segment.title,
                "description": segment.description,
                "atmosphere": segment.atmosphere,
                "video_prompt": segment.video_prompt,
                "duration_secs": segment.duration_secs,
                "shot_type": "",
                "angle": "",
                "movement": "",
                "scene_bible_id": segment.scene_bible_id,
                "join_mode": segment.join_mode,
                "binds": binds.iter().map(|row| json!({
                    "bible_id": row.bible_id,
                    "kind": row.kind
                })).collect::<Vec<_>>(),
                "stylings": store.shot_stylings(&segment.id).unwrap_or_default()
                    .into_iter()
                    .map(|(bible_id, styling_id)| json!({
                        "bible_id": bible_id,
                        "styling_id": styling_id
                    }))
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    json!(rows).to_string()
}

fn restore_board(
    store: &ProductionStore,
    episode_id: &str,
    payload: &str,
) -> Result<(), String> {
    let value: Value =
        serde_json::from_str(payload).map_err(|_| "json".to_string())?;
    let Some(items) = value.as_array() else {
        return Err("json".to_string());
    };
    store
        .clear_board(episode_id)
        .map_err(|_| "store".to_string())?;
    for (index, item) in items.iter().enumerate() {
        let number = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let duration = item
            .get("duration_secs")
            .and_then(Value::as_i64)
            .and_then(|value| u32::try_from(value).ok())
            .unwrap_or(8);
        let id = store
            .insert_segment(&flowy_production::SegmentDraft {
                episode_id,
                number,
                title: item.get("title").and_then(Value::as_str).unwrap_or(""),
                shot_type: item
                    .get("shot_type")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                angle: item.get("angle").and_then(Value::as_str).unwrap_or(""),
                movement: item
                    .get("movement")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                description: item
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                atmosphere: item
                    .get("atmosphere")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                video_prompt: item
                    .get("video_prompt")
                    .and_then(Value::as_str)
                    .unwrap_or(""),
                duration_secs: duration,
                scene_bible_id: item
                    .get("scene_bible_id")
                    .and_then(Value::as_str),
                join_mode: item
                    .get("join_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("independent"),
            })
            .map_err(|_| "store".to_string())?;
        if let Some(binds) = item.get("binds").and_then(Value::as_array) {
            for bind in binds {
                let Some(bible_id) =
                    bind.get("bible_id").and_then(Value::as_str)
                else {
                    continue;
                };
                let kind =
                    bind.get("kind").and_then(Value::as_str).unwrap_or("");
                store
                    .bind_segment(&id, bible_id, kind)
                    .map_err(|_| "store".to_string())?;
            }
        }
        if let Some(stylings) = item.get("stylings").and_then(Value::as_array) {
            for pick in stylings {
                let Some(bible_id) =
                    pick.get("bible_id").and_then(Value::as_str)
                else {
                    continue;
                };
                let Some(styling_id) =
                    pick.get("styling_id").and_then(Value::as_str)
                else {
                    continue;
                };
                store
                    .set_shot_styling(&id, bible_id, Some(styling_id))
                    .map_err(|_| "store".to_string())?;
            }
        }
    }
    Ok(())
}

pub(super) fn batch_bind(
    store: &ProductionStore,
    episode_id: &str,
    selected: &[String],
    scene: &str,
    ops: &[(String, bool)],
) -> Result<usize, String> {
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let segments = store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?;
    let mut count = 0_usize;
    for segment in segments {
        if !selected.is_empty() && !selected.iter().any(|id| id == &segment.id)
        {
            continue;
        }
        if scene == "clear" {
            store
                .unbind_kind(&segment.id, "scene")
                .map_err(|_| "store".to_string())?;
            store
                .set_scene_bible_id(&segment.id, None)
                .map_err(|_| "store".to_string())?;
        } else if let Some(scene_id) = scene.strip_prefix("set:")
            && let Some(asset) =
                assets.iter().find(|asset| asset.bible_id == scene_id)
        {
            bind_asset(store, &segment.id, asset)?;
        }
        for (bible_id, add) in ops {
            let Some(asset) =
                assets.iter().find(|asset| asset.bible_id == *bible_id)
            else {
                continue;
            };
            if *add {
                bind_asset(store, &segment.id, asset)?;
            } else {
                store
                    .unbind_segment(&segment.id, bible_id)
                    .map_err(|_| "store".to_string())?;
                if asset.kind == "scene" {
                    store
                        .set_scene_bible_id(&segment.id, None)
                        .map_err(|_| "store".to_string())?;
                }
            }
        }
        count = count.saturating_add(1);
    }
    Ok(count)
}

pub(super) fn retry_failed_videos(
    store: &ProductionStore,
    episode_id: &str,
    model: &str,
    aspect: &str,
    resolution: &str,
) -> Result<usize, String> {
    let tasks = store.open_tasks().map_err(|_| "store".to_string())?;
    let mut count = 0_usize;
    for task in tasks {
        if task.kind != "video" || task.stage != TaskStage::Failed {
            continue;
        }
        if task.episode_id.as_deref() != Some(episode_id) {
            continue;
        }
        let Some(segment_id) = task.segment_id.clone() else {
            continue;
        };
        if recover_task(store, &task.id).is_err() {
            enqueue_video(
                store,
                episode_id,
                &segment_id,
                model,
                aspect,
                resolution,
                true,
            )?;
        }
        count = count.saturating_add(1);
    }
    Ok(count)
}

pub(super) fn retry_shot_video(
    store: &ProductionStore,
    episode_id: &str,
    segment_id: &str,
    model: &str,
    aspect: &str,
    resolution: &str,
) -> Result<(), String> {
    if let Some(task) = failed_video_task(store, segment_id)
        && recover_task(store, &task.id).is_ok()
    {
        return Ok(());
    }
    enqueue_video(
        store, episode_id, segment_id, model, aspect, resolution, true,
    )
}

fn failed_video_task(
    store: &ProductionStore,
    segment_id: &str,
) -> Option<flowy_production::TaskRow> {
    store.open_tasks().ok()?.into_iter().rev().find(|task| {
        task.kind == "video"
            && task.stage == TaskStage::Failed
            && task.segment_id.as_deref() == Some(segment_id)
    })
}

pub(super) fn write_sidecars(
    store: &ProductionStore,
    episode_id: &str,
    selected: &[String],
    kind: &str,
) -> Result<String, String> {
    if kind == "jianying" {
        return export_jianying(store, episode_id, selected);
    }
    let mut spoken = Vec::new();
    let mut duration_ms = 0_u64;
    for segment in store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?
    {
        if !selected.is_empty() && !selected.iter().any(|id| id == &segment.id)
        {
            continue;
        }
        if store.primary_take(&segment.id).ok().flatten().is_none() {
            continue;
        }
        let seconds =
            u64::from(u32::try_from(segment.duration_secs).unwrap_or(8));
        duration_ms = duration_ms.saturating_add(seconds.saturating_mul(1000));
        spoken.extend(cue_lines(&segment.description));
    }
    let spans = time_dialogue(
        &spoken.iter().map(String::as_str).collect::<Vec<_>>(),
        duration_ms.max(1),
    )
    .map_err(|_| "export".to_string())?;
    let (rel, body) = if kind == "ass" {
        (format!("成片/{episode_id}-subs.ass"), ass_text(&spans))
    } else {
        (format!("成片/{episode_id}-subs.srt"), srt_text(&spans))
    };
    store
        .write_rel(&rel, body.as_bytes())
        .map_err(|_| "store".to_string())?;
    Ok(rel)
}

fn srt_text(spans: &[flowy_media_compose::CueSpan]) -> String {
    let mut text = String::new();
    for (index, span) in spans.iter().enumerate() {
        let _ = std::fmt::Write::write_fmt(
            &mut text,
            format_args!(
                "{}\n{} --> {}\n{}\n\n",
                index + 1,
                stamp_srt(span.start_ms),
                stamp_srt(span.end_ms),
                span.text
            ),
        );
    }
    text
}

fn ass_text(spans: &[flowy_media_compose::CueSpan]) -> String {
    let mut text = String::from(
        "[Script Info]\nScriptType: v4.00+\nPlayResX: 720\nPlayResY: 1280\n\n[V4+ Styles]\nFormat: Name, Fontname, Fontsize, PrimaryColour, OutlineColour, Bold, Alignment, MarginV\nStyle: Default,Microsoft YaHei,48,&H00FFFFFF,&H00000000,0,2,48\n\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n",
    );
    for span in spans {
        let _ = std::fmt::Write::write_fmt(
            &mut text,
            format_args!(
                "Dialogue: 0,{},{},Default,,0,0,0,,{}\n",
                stamp_ass(span.start_ms),
                stamp_ass(span.end_ms),
                span.text.replace('\n', "\\N")
            ),
        );
    }
    text
}

fn stamp_srt(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let seconds = (ms / 1000) % 60;
    let millis = ms % 1000;
    format!("{hours:02}:{minutes:02}:{seconds:02},{millis:03}")
}

fn stamp_ass(ms: u64) -> String {
    let hours = ms / 3_600_000;
    let minutes = (ms / 60_000) % 60;
    let seconds = (ms / 1000) % 60;
    let centis = (ms % 1000) / 10;
    format!("{hours}:{minutes:02}:{seconds:02}.{centis:02}")
}
