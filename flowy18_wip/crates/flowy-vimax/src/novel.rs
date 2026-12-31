//! Novel2video text plan: compress → events → keyword RAG → scenes.
//! Follows Flowy 1.7.7 `nomi-vimax/src/pipelines/novel2video.rs`.
#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "prompt templates use {placeholders} that are replaced, not formatted"
)]

use std::fmt::Write as _;
use std::path::Path;

use serde::Deserialize;

use crate::backends::VimaxChat;
use crate::error::{VimaxError, VimaxResult};
use crate::session::SessionRecord;

const AGGREGATE_SYSTEM: &str = include_str!(
    "../prompts/novel_compressor__system_prompt_template_aggregate.txt"
);
const AGGREGATE_USER: &str = include_str!(
    "../prompts/novel_compressor__human_prompt_template_aggregate.txt"
);
const EVENT_SYSTEM: &str = include_str!(
    "../prompts/event_extractor__system_prompt_template_extract_events.txt"
);
const EVENT_USER: &str = include_str!(
    "../prompts/event_extractor__human_prompt_template_extract_next_event.txt"
);
const SCENE_SYSTEM: &str = include_str!(
    "../prompts/scene_extractor__system_prompt_template_get_next_scene.txt"
);
const SCENE_USER: &str = include_str!(
    "../prompts/scene_extractor__human_prompt_template_get_next_scene.txt"
);
const MERGE_EVENT_SYSTEM: &str = include_str!(
    "../prompts/global_information_planner__system_prompt_template_merge_characters_across_scenes_in_event.txt"
);
const MERGE_EVENT_USER: &str = include_str!(
    "../prompts/global_information_planner__human_prompt_template_merge_characters_across_scenes_in_event.txt"
);
const MERGE_NOVEL_SYSTEM: &str = include_str!(
    "../prompts/global_information_planner__system_prompt_template_merge_characters_to_existing_characters_in_novel.txt"
);
const MERGE_NOVEL_USER: &str = include_str!(
    "../prompts/global_information_planner__human_prompt_template_merge_characters_to_existing_characters_in_novel.txt"
);

#[derive(Debug, Clone, Deserialize)]
struct Event {
    #[serde(default)]
    index: i32,
    #[serde(default)]
    is_last: bool,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Scene {
    #[serde(default)]
    is_last: bool,
    #[serde(default)]
    script: String,
    #[serde(default)]
    characters: Vec<String>,
}

pub struct NovelPlan {
    pub story: String,
    pub script: String,
    pub characters: String,
}

/// Save, compress, extract events/scenes, and return the film script.
pub fn plan_text_artifacts(
    chat: &dyn VimaxChat,
    working: &Path,
    record: &SessionRecord,
) -> VimaxResult<NovelPlan> {
    let novel = record.novel_text.trim();
    if novel.is_empty() {
        return Err(VimaxError::InvalidParams("empty brief".into()));
    }
    let novel_dir = working.join("novel");
    flowy_core::fs::create_dir_all(&novel_dir)?;
    flowy_core::fs::write(novel_dir.join("novel.txt"), novel.as_bytes())?;
    let chunks = crate::planning::novel_chunks_overlap(novel, 4000, 400);
    for (index, chunk) in chunks.iter().enumerate() {
        flowy_core::fs::write(
            novel_dir.join(format!("novel_chunk_{index}.txt")),
            chunk.as_bytes(),
        )?;
    }
    let compressed = {
        let chunked = crate::planning::compress_novel(chat, record)?;
        if chunks.len() <= 1 {
            chunked
        } else {
            aggregate_chunks(chat, &chunked)?
        }
    };
    flowy_core::fs::write(
        novel_dir.join("novel_compressed.txt"),
        compressed.as_bytes(),
    )?;
    let events = extract_events(chat, &compressed)?;
    let events_dir = working.join("events");
    flowy_core::fs::create_dir_all(&events_dir)?;
    flowy_core::fs::write(
        events_dir.join("events.json"),
        serde_json::to_vec_pretty(&events_json(&events))
            .unwrap_or_else(|_| b"[]".to_vec()),
    )?;
    let mut scripts = Vec::new();
    let mut novel_characters = String::from("[]");
    for event in &events {
        let relevant = crate::rag::retrieve_relevant_chunks(
            &event.description,
            &chunks,
            5,
        );
        let rel_dir = working
            .join("relevant_chunks")
            .join(format!("event_{}", event.index));
        flowy_core::fs::create_dir_all(&rel_dir)?;
        for (index, chunk) in relevant.iter().enumerate() {
            flowy_core::fs::write(
                rel_dir.join(format!("chunk_{index}-score_rag.txt")),
                chunk.as_bytes(),
            )?;
        }
        let scenes = extract_scenes(chat, event, &relevant, record)?;
        let scenes_dir = working
            .join("scenes")
            .join(format!("event_{}", event.index));
        flowy_core::fs::create_dir_all(&scenes_dir)?;
        flowy_core::fs::write(
            scenes_dir.join("scenes.json"),
            serde_json::to_vec_pretty(&scenes_json(&scenes))
                .unwrap_or_else(|_| b"[]".to_vec()),
        )?;
        for (scene_index, scene) in scenes.iter().enumerate() {
            let scene_work = working
                .join("scene_renders")
                .join(format!("event_{}", event.index))
                .join(format!("scene_{scene_index}"));
            flowy_core::fs::create_dir_all(&scene_work)?;
            flowy_core::fs::write(
                scene_work.join("script.txt"),
                scene.script.as_bytes(),
            )?;
            if !scene.script.trim().is_empty() {
                scripts.push(scene.script.clone());
            }
        }
        let event_chars = merge_event_characters(chat, &scenes)?;
        novel_characters =
            merge_novel_characters(chat, &novel_characters, &event_chars)?;
    }
    if scripts.is_empty() {
        return Err(VimaxError::InvalidParams(
            "novel scene extraction returned no script".into(),
        ));
    }
    let script = scripts.join("\n\n");
    let global_dir = working.join("global_information");
    flowy_core::fs::create_dir_all(&global_dir)?;
    flowy_core::fs::write(
        global_dir.join("characters.json"),
        novel_characters.as_bytes(),
    )?;
    Ok(NovelPlan {
        story: compressed,
        script,
        characters: novel_characters,
    })
}

/// Scene scripts written under `scene_renders/event_*/scene_*`.
#[must_use]
pub fn scene_scripts(working: &Path) -> Vec<String> {
    let root = working.join("scene_renders");
    let Ok(events) = flowy_core::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut event_dirs: Vec<_> =
        events.flatten().map(|entry| entry.path()).collect();
    event_dirs.sort();
    let mut scripts = Vec::new();
    for event_dir in event_dirs {
        let Ok(scenes) = flowy_core::fs::read_dir(&event_dir) else {
            continue;
        };
        let mut scene_dirs: Vec<_> =
            scenes.flatten().map(|entry| entry.path()).collect();
        scene_dirs.sort();
        for scene_dir in scene_dirs {
            if let Ok(text) =
                flowy_core::fs::read_to_string(scene_dir.join("script.txt"))
                && !text.trim().is_empty()
            {
                scripts.push(text);
            }
        }
    }
    scripts
}

fn aggregate_chunks(
    chat: &dyn VimaxChat,
    compressed: &str,
) -> VimaxResult<String> {
    let parts: Vec<&str> = compressed.split("\n\n").collect();
    let mut tagged = String::new();
    for (index, chunk) in parts.iter().enumerate() {
        let _ = write!(
            tagged,
            "<CHUNK_{index}_START>\n{chunk}\n<CHUNK_{index}_END>\n"
        );
    }
    let user = AGGREGATE_USER.replace("{chunks}", &tagged);
    chat.complete_text(AGGREGATE_SYSTEM, &user)
}

fn extract_events(
    chat: &dyn VimaxChat,
    compressed: &str,
) -> VimaxResult<Vec<Event>> {
    let system = EVENT_SYSTEM.replace(
        "{format_instructions}",
        "Return JSON {\"events\":[{\"index\":0,\"is_last\":true,\"description\":\"\"}]}",
    );
    let user = format!(
        "<NOVEL_TEXT_START>\n{compressed}\n<NOVEL_TEXT_END>\n\nExtract **all** sequential events from the compressed novel text above in one response."
    );
    if let Ok(raw) = chat.complete_text(&system, &user)
        && let Some(events) = parse_events(&raw)
        && !events.is_empty()
    {
        return Ok(events);
    }
    let mut events: Vec<Event> = Vec::new();
    loop {
        if events.len() >= 50 {
            return Err(VimaxError::InvalidParams(
                "event extraction exceeded 50 without is_last".into(),
            ));
        }
        let extracted = events
            .iter()
            .map(|event| event.description.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let user = EVENT_USER
            .replace("{novel_text}", compressed)
            .replace("{extracted_events}", &extracted);
        let raw = chat.complete_text(&system, &user)?;
        let event: Event = parse_event(&raw).ok_or_else(|| {
            VimaxError::InvalidParams("event JSON missing".into())
        })?;
        let last = event.is_last;
        events.push(event);
        if last {
            break;
        }
    }
    Ok(events)
}

fn extract_scenes(
    chat: &dyn VimaxChat,
    event: &Event,
    fragments: &[String],
    record: &SessionRecord,
) -> VimaxResult<Vec<Scene>> {
    let (clip_min, clip_max) =
        crate::planning::clip_bounds_for_model(&record.video_model);
    let system = SCENE_SYSTEM
        .replace(
            "{format_instructions}",
            "Return JSON {\"index\":0,\"is_last\":true,\"script\":\"\",\"characters\":[]}",
        )
        .replace("{clip_min_secs}", &clip_min.to_string())
        .replace("{clip_max_secs}", &clip_max.to_string());
    let mut tagged = String::new();
    for (index, fragment) in fragments.iter().enumerate() {
        let _ = write!(
            tagged,
            "<FRAGMENT_{index}_START>\n{fragment}\n<FRAGMENT_{index}_END>\n"
        );
    }
    let mut scenes: Vec<Scene> = Vec::new();
    loop {
        if scenes.len() >= 5 {
            break;
        }
        let mut previous = String::new();
        for (index, scene) in scenes.iter().enumerate() {
            let _ = write!(
                previous,
                "<SCENE_{index}_START>\n{}\n<SCENE_{index}_END>\n",
                scene.script
            );
        }
        let user = SCENE_USER
            .replace("{event_description}", &event.description)
            .replace("{context_fragments}", &tagged)
            .replace("{previous_scenes}", &previous);
        let raw = chat.complete_text(&system, &user)?;
        let scene: Scene = parse_scene(&raw).ok_or_else(|| {
            VimaxError::InvalidParams("scene JSON missing".into())
        })?;
        let last = scene.is_last;
        scenes.push(scene);
        if last {
            break;
        }
    }
    if scenes.is_empty() {
        return Err(VimaxError::InvalidParams("empty event scenes".into()));
    }
    Ok(scenes)
}

fn merge_event_characters(
    chat: &dyn VimaxChat,
    scenes: &[Scene],
) -> VimaxResult<String> {
    let mut sequence = String::new();
    for (index, scene) in scenes.iter().enumerate() {
        let _ = write!(
            sequence,
            "<SCENE_{index}_START>\n{}\ncharacters: {}\n<SCENE_{index}_END>\n",
            scene.script,
            scene.characters.join(", ")
        );
    }
    let user = MERGE_EVENT_USER.replace("{scenes_sequence}", &sequence);
    chat.complete_text(MERGE_EVENT_SYSTEM, &user)
}

fn merge_novel_characters(
    chat: &dyn VimaxChat,
    existing: &str,
    event_chars: &str,
) -> VimaxResult<String> {
    let user = MERGE_NOVEL_USER
        .replace("{existing_characters_in_novel}", existing)
        .replace("{characters_in_event}", event_chars);
    chat.complete_text(MERGE_NOVEL_SYSTEM, &user)
}

fn parse_events(raw: &str) -> Option<Vec<Event>> {
    let json = extract_json(raw)?;
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(json) {
        if let Some(list) = value.get("events").and_then(|item| item.as_array())
        {
            return serde_json::from_value(serde_json::Value::Array(
                list.clone(),
            ))
            .ok();
        }
        if value.is_array() {
            return serde_json::from_str(json).ok();
        }
    }
    None
}

fn parse_event(raw: &str) -> Option<Event> {
    let json = extract_json(raw)?;
    serde_json::from_str(json).ok()
}

fn parse_scene(raw: &str) -> Option<Scene> {
    let json = extract_json(raw)?;
    serde_json::from_str(json).ok()
}

fn events_json(events: &[Event]) -> serde_json::Value {
    serde_json::json!(
        events
            .iter()
            .map(|event| serde_json::json!({
                "index": event.index,
                "is_last": event.is_last,
                "description": event.description,
            }))
            .collect::<Vec<_>>()
    )
}

fn scenes_json(scenes: &[Scene]) -> serde_json::Value {
    serde_json::json!(
        scenes
            .iter()
            .map(|scene| serde_json::json!({
                "is_last": scene.is_last,
                "script": scene.script,
                "characters": scene.characters,
            }))
            .collect::<Vec<_>>()
    )
}

fn extract_json(raw: &str) -> Option<&str> {
    if let (Some(start), Some(end)) = (raw.find('{'), raw.rfind('}')) {
        return raw.get(start..=end);
    }
    if let (Some(start), Some(end)) = (raw.find('['), raw.rfind(']')) {
        return raw.get(start..=end);
    }
    None
}
