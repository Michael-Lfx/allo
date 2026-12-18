//! Studio tools over the per-opus creation store.
//!
//! These enqueue rows. The media executor performs them later. Spending tools
//! still wait for approval before this function runs.

use std::path::Path;

use flowy_agent_core::{SessionOrigin, ToolExecutionResult};
use flowy_core::fs;
use flowy_creation::load_catalog;
use flowy_production::{ProductionStore, SegmentDraft, studios_dir};
use serde_json::{Value, json};

use crate::policy::is_project;
use crate::session::bound_folder;

const WRITES: &[&str] = &[
    "episode_upsert",
    "asset_extract",
    "segment_save",
    "image_submit",
    "video_submit",
    "take_adopt",
    "export_submit",
];

pub fn run_production(
    catalog: &Path,
    origin: &SessionOrigin,
    session_id: Option<&str>,
    name: &str,
    args: &Value,
) -> ToolExecutionResult {
    if WRITES.contains(&name) && !is_project(origin) {
        return ToolExecutionResult::error(
            "session",
            "production writes belong to the project session",
        );
    }
    let Some(session_id) = session_id.filter(|id| !id.is_empty()) else {
        return ToolExecutionResult::error(
            "session",
            "production writes belong to the project session",
        );
    };
    let folder = match bound_folder(catalog, session_id) {
        Ok(folder) => folder,
        Err(error) => return *error,
    };
    let Some(opus_id) = load_catalog(catalog).ok().and_then(|loaded| {
        loaded
            .bound_to(session_id)
            .map(|work| work.opus_id().to_string())
    }) else {
        return ToolExecutionResult::error(
            "unbound",
            "this session has no opus",
        );
    };
    let store = match ProductionStore::open(
        &studios_dir(catalog).join(format!("{opus_id}.sqlite")),
        &folder,
    ) {
        Ok(store) => store,
        Err(error) => {
            return ToolExecutionResult::error("store", error.to_string());
        }
    };
    match name {
        "studio_status" => status(&store, &opus_id),
        "episode_upsert" => episode_upsert(&store, &folder, args),
        "asset_extract" => extract(&store, args),
        "segment_save" => segment_save(&store, args),
        "image_submit" => image_submit(&store, args),
        "video_submit" => video_submit(&store, args),
        "take_adopt" => take_adopt(&store, args),
        "export_submit" => export_submit(&store, args),
        _ => ToolExecutionResult::error("tool", "unknown studio tool"),
    }
}

pub fn parameters(name: &str) -> Value {
    match name {
        "episode_upsert" => object(&["number", "title", "script_rel"]),
        "asset_extract" => json!({
            "type": "object",
            "properties": {
                "episode_number": { "type": "integer" },
                "characters": { "type": "array" },
                "scenes": { "type": "array" },
                "props": { "type": "array" }
            },
            "required": ["episode_number"],
            "additionalProperties": true
        }),
        "export_submit" => object(&["episode_number"]),
        "segment_save" => json!({
            "type": "object",
            "properties": {
                "episode_number": { "type": "integer" },
                "number": { "type": "integer" },
                "title": { "type": "string" },
                "description": { "type": "string" },
                "atmosphere": { "type": "string" },
                "video_prompt": { "type": "string" },
                "prompt": { "type": "string" },
                "duration": { "type": "integer" },
                "shot_type": { "type": "string" },
                "angle": { "type": "string" },
                "movement": { "type": "string" },
                "scene": { "type": "string" },
                "characters": { "type": "array" },
                "props": { "type": "array" }
            },
            "required": ["episode_number", "number", "description"],
            "additionalProperties": true
        }),
        "image_submit" => object(&["name", "kind"]),
        "video_submit" => object(&["episode_number", "segment_number"]),
        "take_adopt" => object(&["take_id"]),
        _ => empty(),
    }
}

/// A changing file size stands in for the old book generation.
#[must_use]
pub fn production_generation(data_root: &Path) -> u64 {
    let dir = studios_dir(&crate::catalog_path(data_root));
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let Ok(meta) = fs::metadata(entry.path()) else {
            continue;
        };
        total = total.saturating_add(meta.len());
    }
    total
}

fn status(store: &ProductionStore, opus_id: &str) -> ToolExecutionResult {
    let _ = store.deliver_wakes();
    let episodes = store.episodes().map_or(0, |rows| rows.len());
    let tasks = store.open_tasks().map_or(0, |rows| rows.len());
    ToolExecutionResult::success_text(
        format!("opus={opus_id} episodes={episodes} open_tasks={tasks}"),
        json!({ "opus_id": opus_id, "episodes": episodes, "open_tasks": tasks }),
    )
}

fn episode_upsert(
    store: &ProductionStore,
    folder: &Path,
    args: &Value,
) -> ToolExecutionResult {
    let Some(number) = number_field(args, "number") else {
        return ToolExecutionResult::error("missing", "number");
    };
    let title =
        text_field(args, "title").unwrap_or_else(|| format!("第 {number} 集"));
    let rel = text_field(args, "script_rel")
        .unwrap_or_else(|| format!("剧本/ep{number:02}-draft.md"));
    if !fs::is_file(folder.join(&rel)) {
        return ToolExecutionResult::error("script", "script file is missing");
    }
    match store.ensure_episode(i64::from(number), &title, &rel) {
        Ok(id) => ToolExecutionResult::success_text(
            format!("episode={id}"),
            json!({ "episode_id": id }),
        ),
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn extract(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(number) = number_field(args, "episode_number") else {
        return ToolExecutionResult::error("missing", "episode_number");
    };
    let Ok(episodes) = store.episodes() else {
        return ToolExecutionResult::error("store", "episodes");
    };
    if !episodes
        .iter()
        .any(|episode| episode.episode_number == i64::from(number))
    {
        return ToolExecutionResult::error("missing", "episode");
    }
    if args.get("characters").is_none()
        && args.get("scenes").is_none()
        && args.get("props").is_none()
    {
        return ToolExecutionResult::error(
            "missing",
            "characters, scenes, or props",
        );
    }
    let sheet = flowy_production::parse_cast(args);
    match flowy_production::save_cast(store, &sheet) {
        Ok(count) => ToolExecutionResult::success_text(
            format!("assets={count}"),
            json!({ "assets": count }),
        ),
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn segment_save(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(episode_number) = number_field(args, "episode_number") else {
        return ToolExecutionResult::error("missing", "episode_number");
    };
    let Some(number) = number_field(args, "number") else {
        return ToolExecutionResult::error("missing", "number");
    };
    let Ok(episodes) = store.episodes() else {
        return ToolExecutionResult::error("store", "episodes");
    };
    let Some(episode) = episodes
        .into_iter()
        .find(|episode| episode.episode_number == i64::from(episode_number))
    else {
        return ToolExecutionResult::error("missing", "episode");
    };
    let title =
        text_field(args, "title").unwrap_or_else(|| format!("段落 {number}"));
    let description = text_field(args, "description").unwrap_or_default();
    let prompt = text_field(args, "video_prompt")
        .or_else(|| text_field(args, "prompt"))
        .unwrap_or_else(|| description.clone());
    let duration = number_field(args, "duration").unwrap_or(12).clamp(8, 15);
    let shot_type =
        text_field(args, "shot_type").unwrap_or_else(|| "中景".to_string());
    let angle = text_field(args, "angle").unwrap_or_else(|| "平视".to_string());
    let movement =
        text_field(args, "movement").unwrap_or_else(|| "固定".to_string());
    let atmosphere = text_field(args, "atmosphere").unwrap_or_default();
    let assets = store.assets().unwrap_or_default();
    let scene_id = text_field(args, "scene").and_then(|name| {
        assets
            .iter()
            .find(|asset| {
                asset.kind == "scene"
                    && (asset.name == name || asset.name.starts_with(&name))
            })
            .map(|asset| asset.bible_id.clone())
    });
    let previous = store.segments(&episode.id).unwrap_or_default();
    let continues = previous.iter().any(|segment| {
        segment.segment_number == i64::from(number.saturating_sub(1))
            && segment.scene_bible_id == scene_id
            && scene_id.is_some()
    });
    let saved = store.insert_segment(&SegmentDraft {
        episode_id: &episode.id,
        number,
        title: &title,
        shot_type: &shot_type,
        angle: &angle,
        movement: &movement,
        description: &description,
        atmosphere: &atmosphere,
        video_prompt: &prompt,
        duration_secs: duration,
        scene_bible_id: scene_id.as_deref(),
        join_mode: if continues { "continue" } else { "independent" },
    });
    let Ok(id) = saved else {
        return ToolExecutionResult::error("store", "segment");
    };
    if let Some(scene_id) = scene_id.as_deref() {
        let _ = store.bind_segment(&id, scene_id, "scene");
    }
    for name in flowy_production::name_list(args.get("characters")) {
        if let Some(asset) = assets
            .iter()
            .find(|asset| asset.kind == "character" && asset.name == name)
        {
            let _ = store.bind_segment(&id, &asset.bible_id, "character");
        }
    }
    for name in flowy_production::name_list(args.get("props")) {
        if let Some(asset) = assets
            .iter()
            .find(|asset| asset.kind == "prop" && asset.name == name)
        {
            let _ = store.bind_segment(&id, &asset.bible_id, "prop");
        }
    }
    ToolExecutionResult::success_text(
        format!("segment={id}"),
        json!({ "segment_id": id }),
    )
}

fn image_submit(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(name) = text_field(args, "name") else {
        return ToolExecutionResult::error("missing", "name");
    };
    let kind =
        text_field(args, "kind").unwrap_or_else(|| "character".to_string());
    let assets = store.assets().unwrap_or_default();
    let existing = assets
        .iter()
        .find(|asset| asset.kind == kind && asset.name == name);
    let (bible_id, rel) = if let Some(asset) = existing {
        (asset.bible_id.clone(), asset.file_rel.clone())
    } else {
        let rel = flowy_production::bible_rel(&kind, &name);
        let Ok(bible_id) = store.upsert_bible(&kind, &name, &rel) else {
            return ToolExecutionResult::error("store", "bible");
        };
        (bible_id, rel)
    };
    let markdown = store.read_rel(&rel).map_or(String::new(), |bytes| {
        String::from_utf8_lossy(&bytes).into_owned()
    });
    let prompt = flowy_production::image_prompt(&kind, &name, &markdown, "");
    let payload = json!({ "model": "image", "prompt": prompt }).to_string();
    match store.enqueue_payload(
        "image",
        None,
        None,
        Some(&bible_id),
        &payload,
        false,
    ) {
        Ok(id) => ToolExecutionResult::success_text(
            format!("task={id}"),
            json!({ "task_id": id }),
        ),
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn video_submit(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(episode_number) = number_field(args, "episode_number") else {
        return ToolExecutionResult::error("missing", "episode_number");
    };
    let Some(segment_number) = number_field(args, "segment_number") else {
        return ToolExecutionResult::error("missing", "segment_number");
    };
    let Ok(episodes) = store.episodes() else {
        return ToolExecutionResult::error("store", "episodes");
    };
    let Some(episode) = episodes
        .into_iter()
        .find(|episode| episode.episode_number == i64::from(episode_number))
    else {
        return ToolExecutionResult::error("missing", "episode");
    };
    let Ok(segments) = store.segments(&episode.id) else {
        return ToolExecutionResult::error("store", "segments");
    };
    let Some(segment) = segments
        .into_iter()
        .find(|segment| segment.segment_number == i64::from(segment_number))
    else {
        return ToolExecutionResult::error("missing", "segment");
    };
    let payload = json!({
        "model": "video",
        "prompt": segment.video_prompt,
        "duration": segment.duration_secs,
        "aspect_ratio": "9:16",
        "generate_audio": true
    })
    .to_string();
    match store.enqueue_payload(
        "video",
        Some(&episode.id),
        Some(&segment.id),
        None,
        &payload,
        false,
    ) {
        Ok(id) => ToolExecutionResult::success_text(
            format!("task={id}"),
            json!({ "task_id": id }),
        ),
        Err(flowy_production::StoreError::UnknownSubmit) => {
            ToolExecutionResult::error(
                "unknown_submit",
                "a previous submit has no upstream id",
            )
        }
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn take_adopt(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(take_id) = text_field(args, "take_id") else {
        return ToolExecutionResult::error("missing", "take_id");
    };
    match store.adopt_take(&take_id) {
        Ok(()) => ToolExecutionResult::success_text(
            format!("take={take_id}"),
            json!({ "take_id": take_id }),
        ),
        Err(_) => ToolExecutionResult::error("missing", "take"),
    }
}

fn export_submit(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(number) = number_field(args, "episode_number") else {
        return ToolExecutionResult::error("missing", "episode_number");
    };
    let Ok(episodes) = store.episodes() else {
        return ToolExecutionResult::error("store", "episodes");
    };
    let Some(episode) = episodes
        .into_iter()
        .find(|episode| episode.episode_number == i64::from(number))
    else {
        return ToolExecutionResult::error("missing", "episode");
    };
    let Ok(segments) = store.segments(&episode.id) else {
        return ToolExecutionResult::error("store", "segments");
    };
    let ids: Vec<String> = segments
        .into_iter()
        .filter(|segment| {
            store.primary_take(&segment.id).ok().flatten().is_some()
        })
        .map(|segment| segment.id)
        .collect();
    if ids.is_empty() {
        return ToolExecutionResult::error("export", "no primary take");
    }
    match store.queue_export(&episode.id, &json!(ids).to_string(), false) {
        Ok(id) => ToolExecutionResult::success_text(
            format!("export={id}"),
            json!({ "export_id": id }),
        ),
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn text_field(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn number_field(args: &Value, key: &str) -> Option<u32> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
}

fn empty() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false
    })
}

fn object(keys: &[&str]) -> Value {
    let mut properties = serde_json::Map::new();
    for key in keys {
        properties.insert((*key).to_string(), json!({ "type": "string" }));
    }
    json!({
        "type": "object",
        "properties": properties,
        "additionalProperties": false
    })
}
