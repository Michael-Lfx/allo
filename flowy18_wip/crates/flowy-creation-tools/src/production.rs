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
        "asset_extract" => extract(&store, &folder, args),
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
        "asset_extract" | "export_submit" => object(&["episode_number"]),
        "segment_save" => object(&[
            "episode_number",
            "number",
            "title",
            "description",
            "prompt",
            "duration",
        ]),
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

fn extract(
    store: &ProductionStore,
    folder: &Path,
    args: &Value,
) -> ToolExecutionResult {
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
    let Ok(script) = fs::read_to_string(folder.join(&episode.script_rel))
    else {
        return ToolExecutionResult::error("script", "unreadable");
    };
    if flowy_production::script_blocks_extract(&script) {
        return ToolExecutionResult::error(
            "script",
            "script has error-level issues",
        );
    }
    let drafted = flowy_production::draft_segments(&script);
    for segment in &drafted {
        if let Some(scene) = segment.scene_name.as_deref() {
            let _ = store.upsert_bible(
                "scene",
                scene,
                &format!("设定集/地点/{scene}.md"),
            );
        }
        for name in &segment.character_names {
            let _ = store.upsert_bible(
                "character",
                name,
                &format!("设定集/角色/{name}.md"),
            );
        }
    }
    ToolExecutionResult::success_text(
        format!("assets={}", drafted.len()),
        json!({ "segments": drafted.len() }),
    )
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
    let prompt =
        text_field(args, "prompt").unwrap_or_else(|| description.clone());
    let duration = number_field(args, "duration").unwrap_or(8);
    match store.insert_segment(&SegmentDraft {
        episode_id: &episode.id,
        number,
        title: &title,
        shot_type: "中景",
        angle: "平视",
        movement: "固定",
        description: &description,
        atmosphere: "",
        video_prompt: &prompt,
        duration_secs: duration,
        scene_bible_id: None,
        join_mode: "independent",
    }) {
        Ok(id) => ToolExecutionResult::success_text(
            format!("segment={id}"),
            json!({ "segment_id": id }),
        ),
        Err(error) => ToolExecutionResult::error("store", error.to_string()),
    }
}

fn image_submit(store: &ProductionStore, args: &Value) -> ToolExecutionResult {
    let Some(name) = text_field(args, "name") else {
        return ToolExecutionResult::error("missing", "name");
    };
    let kind =
        text_field(args, "kind").unwrap_or_else(|| "character".to_string());
    let Ok(bible_id) =
        store.upsert_bible(&kind, &name, &format!("设定集/{kind}/{name}.md"))
    else {
        return ToolExecutionResult::error("store", "bible");
    };
    let prompt = flowy_production::reference_prompt(&kind, &name, "", "");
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
