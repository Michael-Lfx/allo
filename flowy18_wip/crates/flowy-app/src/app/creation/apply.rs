//! Studio actions write the creation store. They do not call the gateway.

use std::path::{Path, PathBuf};

use flowy_core::fs;
use flowy_core::persistence::atomic_write;
use flowy_creation::{
    CatalogGuard, IdPrefix, OpusLibraryEntry, content_hash, load_catalog,
    new_id, save_text,
};
use flowy_media_gateway::{fit_duration, fit_resolution, video_caps};
use flowy_media_jobs::cancel_task;
use flowy_production::{
    EpisodeRow, MentionSlot, ProductionStore, ProjectRow, SegmentDraft,
    StoreError, TaskFault, TaskStage, bind_mentions, draft_segments,
    import_legacy_json, manuscript_is_usable, prose_preview, reference_prompt,
    script_blocks_extract, studios_dir, style_presets,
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
    Ok(store)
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

pub(super) fn extract_assets(
    store: &ProductionStore,
    script: &str,
) -> Result<usize, String> {
    if script.trim().is_empty() || script_blocks_extract(script) {
        return Err("script".to_string());
    }
    let drafted = draft_segments(script);
    let mut count = 0_usize;
    for segment in &drafted {
        if let Some(scene) = segment.scene_name.as_deref() {
            store
                .upsert_bible(
                    "scene",
                    scene,
                    &format!("设定集/地点/{scene}.md"),
                )
                .map_err(|_| "store".to_string())?;
            count = count.saturating_add(1);
        }
        for name in &segment.character_names {
            store
                .upsert_bible(
                    "character",
                    name,
                    &format!("设定集/角色/{name}.md"),
                )
                .map_err(|_| "store".to_string())?;
            count = count.saturating_add(1);
        }
    }
    Ok(count)
}

pub(super) fn break_storyboard(
    store: &ProductionStore,
    episode_id: &str,
    script: &str,
) -> Result<usize, String> {
    if script.trim().is_empty() || script_blocks_extract(script) {
        return Err("script".to_string());
    }
    let drafted = draft_segments(script);
    for (index, segment) in drafted.iter().enumerate() {
        let number = u32::try_from(index.saturating_add(1)).unwrap_or(u32::MAX);
        let scene_id = segment.scene_name.as_deref().and_then(|name| {
            store.assets().ok().and_then(|assets| {
                assets
                    .into_iter()
                    .find(|asset| asset.kind == "scene" && asset.name == name)
                    .map(|asset| asset.bible_id)
            })
        });
        let segment_id = store
            .insert_segment(&SegmentDraft {
                episode_id,
                number,
                title: &segment.title,
                shot_type: "中景",
                angle: "平视",
                movement: "固定",
                description: &segment.description,
                atmosphere: "",
                video_prompt: &segment.description,
                duration_secs: segment.duration_secs,
                scene_bible_id: scene_id.as_deref(),
                join_mode: if segment.continues {
                    "continue"
                } else {
                    "independent"
                },
            })
            .map_err(|_| "store".to_string())?;
        if let Some(scene_id) = scene_id.as_deref() {
            store
                .bind_segment(&segment_id, scene_id, "scene")
                .map_err(|_| "store".to_string())?;
        }
        for name in &segment.character_names {
            if let Some(bible_id) = store.assets().ok().and_then(|assets| {
                assets
                    .into_iter()
                    .find(|asset| {
                        asset.kind == "character" && asset.name == *name
                    })
                    .map(|asset| asset.bible_id)
            }) {
                store
                    .bind_segment(&segment_id, &bible_id, "character")
                    .map_err(|_| "store".to_string())?;
            }
        }
    }
    Ok(drafted.len())
}

pub(super) fn enqueue_image(
    store: &ProductionStore,
    bible_id: &str,
    model: &str,
    style_id: &str,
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
    let prompt = reference_prompt(&asset.kind, &asset.name, "", style);
    let payload = json!({
        "model": model,
        "prompt": prompt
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
    force: bool,
) -> Result<(), String> {
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    let assets = store.assets().map_err(|_| "store".to_string())?;
    let bound = store.bindings(segment_id).unwrap_or_default();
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
        for asset in assets {
            let Some(rel) = asset.image_rel else {
                continue;
            };
            let mentioned =
                segment.video_prompt.contains(&format!("@{}", asset.name))
                    || segment.description.contains(&asset.name);
            let linked = bound.iter().any(|(name, _)| name == &asset.name);
            let scene = segment.scene_bible_id.as_deref()
                == Some(asset.bible_id.as_str());
            if !(mentioned || linked || scene) {
                continue;
            }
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
        "resolution": fit_resolution(model, "720p"),
        "generate_audio": true,
        "return_last_frame": segment.join_mode == "continue",
        "images": images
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
) -> Result<usize, String> {
    let segments = store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?;
    let mut count = 0_usize;
    for segment in segments {
        if store
            .primary_take(&segment.id)
            .map_err(|_| "store".to_string())?
            .is_some()
        {
            continue;
        }
        enqueue_video(store, episode_id, &segment.id, model, aspect, false)?;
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
) -> Result<(), String> {
    let segments = store
        .segments(episode_id)
        .map_err(|_| "store".to_string())?;
    let mut ids = Vec::new();
    for segment in segments {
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
        .map(|entry| {
            let (aspect, style, status, count) =
                store_summary(catalog, &entry.opus_id, &entry.folder);
            flowy_create::ProjectCard {
                id: entry.opus_id.clone().into(),
                title: entry.title.clone().into(),
                aspect: aspect.into(),
                style: style.into(),
                status: status.into(),
                episodes: count.into(),
            }
        })
        .collect()
}

fn store_summary(
    catalog: &Path,
    opus_id: &str,
    folder: &str,
) -> (String, String, String, String) {
    let Ok(store) = open_store(catalog, opus_id, Path::new(folder)) else {
        return ("9:16".into(), "ink".into(), "draft".into(), "0".into());
    };
    let project = store.project().ok().flatten();
    let count = store.episodes().map_or(0, |rows| rows.len());
    (
        project
            .as_ref()
            .map_or_else(|| "9:16".to_string(), |row| row.aspect_ratio.clone()),
        project
            .as_ref()
            .map_or_else(|| "ink".to_string(), |row| row.style_id.clone()),
        project
            .as_ref()
            .map_or_else(|| "draft".to_string(), |row| row.status.clone()),
        count.to_string(),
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
            let detail = manuscript_text(store, &episode.script_rel)
                .as_deref()
                .and_then(prose_preview)
                .unwrap_or(episode.script_rel);
            flowy_create::EpisodeCard {
                id: episode.id.into(),
                title: episode.title.into(),
                detail: detail.into(),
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
            let state = if asset.image_rel.is_some() {
                "ready"
            } else if let Some(task) = tasks.iter().rev().find(|task| {
                task.bible_id.as_deref() == Some(asset.bible_id.as_str())
            }) {
                if task.stage == TaskStage::Failed {
                    "failed"
                } else {
                    task.stage.as_str()
                }
            } else {
                "waiting"
            };
            flowy_create::AssetCard {
                id: asset.bible_id.into(),
                kind: asset.kind.into(),
                name: asset.name.into(),
                image_rel: asset.image_rel,
                state: state.into(),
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
            let mentions = store
                .bindings(&segment.id)
                .unwrap_or_default()
                .into_iter()
                .map(|(name, _)| name.into())
                .collect();
            flowy_create::SegmentCard {
                id: segment.id.into(),
                title: segment.title.into(),
                prompt: segment.video_prompt.into(),
                duration: segment.duration_secs.to_string().into(),
                state: state.into(),
                join: segment.join_mode.into(),
                mentions,
                takes: takes
                    .into_iter()
                    .map(|take| flowy_create::TakeCard {
                        id: take.id.into(),
                        label: take.rel_path.clone().into(),
                        primary: take.is_primary,
                        poster_rel: take.poster_rel,
                        media_rel: take.rel_path,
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
        .map(|film| flowy_create::FilmCard {
            id: film.id.into(),
            rel: film.film_rel.unwrap_or_default().into(),
            status: film.status.into(),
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

pub(super) fn task_cards(
    store: &ProductionStore,
) -> Vec<flowy_create::TaskCard> {
    store
        .open_tasks()
        .unwrap_or_default()
        .into_iter()
        .map(|task| flowy_create::TaskCard {
            id: task.id.into(),
            label: task.kind.into(),
            stage: task
                .error_text
                .clone()
                .unwrap_or_else(|| task.stage.as_str().to_string())
                .into(),
            can_recover: task.result_url.is_some()
                || task.upstream_id.is_some(),
            can_force: task.fault == Some(TaskFault::SubmissionUnknown)
                || task.fault == Some(TaskFault::GenerationFailed),
            can_cancel: matches!(
                task.stage,
                TaskStage::Queued | TaskStage::Submitting | TaskStage::Polling
            ),
        })
        .collect()
}

pub(super) fn insert_mention(
    store: &ProductionStore,
    episode_id: &str,
    segment_id: &str,
    name: &str,
) -> Result<(), String> {
    let segment = store
        .segment(segment_id)
        .map_err(|_| "segment".to_string())?;
    let prompt = if segment.video_prompt.contains(&format!("@{name}")) {
        segment.video_prompt.clone()
    } else {
        format!("{} @{name}", segment.video_prompt.trim())
    };
    store
        .insert_segment(&SegmentDraft {
            episode_id,
            number: u32::try_from(segment.segment_number).unwrap_or(1),
            title: &segment.title,
            shot_type: "中景",
            angle: "平视",
            movement: "固定",
            description: &segment.description,
            atmosphere: &segment.atmosphere,
            video_prompt: &prompt,
            duration_secs: u32::try_from(segment.duration_secs).unwrap_or(8),
            scene_bible_id: segment.scene_bible_id.as_deref(),
            join_mode: &segment.join_mode,
        })
        .map_err(|_| "store".to_string())?;
    Ok(())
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
        .and_then(|take| take.poster_rel)
}

fn store_message(error: StoreError) -> String {
    match error {
        StoreError::UnknownSubmit => "unknown".to_string(),
        _ => "store".to_string(),
    }
}

pub(super) fn playable(folder: &Path, rel: &str) -> Option<PathBuf> {
    let path = folder.join(rel);
    if flowy_core::file_kind::can_open_with_default_app(&path.to_string_lossy())
    {
        Some(path)
    } else {
        None
    }
}
