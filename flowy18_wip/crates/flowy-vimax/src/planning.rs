//! Planning prompts and storyboard parsing.
//!
//! Prompt files and the idea → story → script → characters → storyboard
//! order follow Flowy 1.7.7 `nomi-vimax`.
#![allow(
    clippy::literal_string_with_formatting_args,
    reason = "prompt templates use {placeholders} that are replaced, not formatted"
)]

use serde::Deserialize;

use crate::domain::WorkflowKind;
use crate::error::{VimaxError, VimaxResult};
use crate::session::SessionRecord;
use crate::shot::ShotPacket;

const STORYBOARD_SYSTEM: &str = include_str!(
    "../prompts/storyboard_artist__system_prompt_template_design_storyboard.txt"
);
const STORYBOARD_USER: &str = include_str!(
    "../prompts/storyboard_artist__human_prompt_template_design_storyboard.txt"
);
const SCREENWRITER_SYSTEM: &str = include_str!(
    "../prompts/screenwriter__system_prompt_template_develop_story.txt"
);
const SCREENWRITER_USER: &str = include_str!(
    "../prompts/screenwriter__human_prompt_template_develop_story.txt"
);
const SCRIPT_SYSTEM: &str = include_str!(
    "../prompts/screenwriter__system_prompt_template_write_script_based_on_story.txt"
);
const SCRIPT_USER: &str = include_str!(
    "../prompts/screenwriter__human_prompt_template_write_script_based_on_story.txt"
);
const CHARACTER_SYSTEM: &str = include_str!(
    "../prompts/character_extractor__system_prompt_template_extract_characters.txt"
);
const CHARACTER_USER: &str = include_str!(
    "../prompts/character_extractor__human_prompt_template_extract_characters.txt"
);
const NOVEL_SYSTEM: &str = include_str!(
    "../prompts/novel_compressor__system_prompt_template_compress_novel_chunk.txt"
);
const NOVEL_USER: &str = include_str!(
    "../prompts/novel_compressor__human_prompt_template_compress_novel_chunk.txt"
);
const DRAMA_SYSTEM: &str = include_str!(
    "../prompts/screenwriter__system_prompt_template_develop_drama_engine.txt"
);
const DRAMA_USER: &str = include_str!(
    "../prompts/screenwriter__human_prompt_template_develop_drama_engine.txt"
);
const POLISH_SYSTEM: &str = include_str!(
    "../prompts/screenwriter__system_prompt_template_polish_scenes.txt"
);
const POLISH_USER: &str = include_str!(
    "../prompts/screenwriter__human_prompt_template_polish_scenes.txt"
);
const VOICE_SYSTEM: &str = include_str!(
    "../prompts/voice_profile_generator__system_prompt_template.txt"
);
const VOICE_USER: &str = include_str!(
    "../prompts/voice_profile_generator__human_prompt_template.txt"
);
const WORLD_SYSTEM: &str =
    include_str!("../prompts/world_assets__system_prompt_template_extract.txt");
const WORLD_USER: &str =
    include_str!("../prompts/world_assets__human_prompt_template_extract.txt");
const PORTRAIT_PROMPT: &str = include_str!(
    "../prompts/character_portraits_generator__prompt_template_three_view.txt"
);
const ENV_PLATE_PROMPT: &str = include_str!(
    "../prompts/world_assets__prompt_template_environment_plate.txt"
);

const CLIP_MAX_SECS: u32 = 15;
const DEFAULT_VISUAL_STYLE: &str = "cinematic film look, believable designed characters, natural wardrobe and lighting, clean healthy facial skin with clear readable features";

/// 1.7.7 leaves the home look unset; planning still applies the cinematic fallback.
#[must_use]
pub fn resolve_visual_style(style: &str) -> String {
    let trimmed = style.trim();
    if trimmed.is_empty() || trimmed == "cinematic" {
        DEFAULT_VISUAL_STYLE.to_string()
    } else if trimmed == "anime" || trimmed == "animeCel" {
        "Japanese anime cel look, clean line art, readable faces, stylized but stable character identity".into()
    } else {
        trimmed.to_string()
    }
}

/// Split a 1.7.7 `script.json` payload, or a plain script, into scene texts.
#[must_use]
pub fn parse_scenes(script: &str) -> Vec<String> {
    let trimmed = script.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(json) = extract_json_object(trimmed)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
        && let Some(list) = value.get("scenes").and_then(|item| item.as_array())
    {
        let scenes = scene_texts(list);
        if !scenes.is_empty() {
            return scenes;
        }
    }
    if let Some(json) = extract_json_array(trimmed)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
        && let Some(list) = value.as_array()
    {
        let scenes = scene_texts(list);
        if !scenes.is_empty() {
            return scenes;
        }
    }
    let mut scenes = Vec::new();
    let mut current = String::new();
    for line in trimmed.lines() {
        let heading = line.trim_start();
        let starts_scene = scene_heading(heading);
        if starts_scene && !current.trim().is_empty() {
            scenes.push(current.trim().to_string());
            current.clear();
        }
        current.push_str(line);
        current.push('\n');
    }
    if !current.trim().is_empty() {
        scenes.push(current.trim().to_string());
    }
    if scenes.is_empty() {
        vec![trimmed.to_string()]
    } else {
        scenes
    }
}

#[derive(Debug, Deserialize)]
struct ShotDraft {
    #[serde(default)]
    idx: i32,
    #[serde(default)]
    title: String,
    #[serde(default, alias = "visualDesc", alias = "visual_desc")]
    visual_desc: String,
    #[serde(default, alias = "audioDesc")]
    audio_desc: String,
    #[serde(default)]
    duration_secs: Option<u32>,
    #[serde(default, alias = "camIdx")]
    cam_idx: i32,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct CharacterDraft {
    #[serde(default)]
    pub idx: i32,
    #[serde(default, alias = "identifierInScene")]
    pub identifier_in_scene: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default, alias = "staticFeatures")]
    pub static_features: String,
    #[serde(default, alias = "dynamicFeatures")]
    pub dynamic_features: String,
    #[serde(default, alias = "voiceProfile")]
    pub voice_profile: serde_json::Value,
    #[serde(default, alias = "needsIdentityAssets")]
    pub needs_identity_assets: Option<bool>,
    #[serde(default, alias = "isVisible")]
    pub is_visible: Option<bool>,
}

impl CharacterDraft {
    fn features(&self) -> String {
        if !self.description.trim().is_empty() {
            return self.description.clone();
        }
        format!(
            "{} {}",
            self.static_features.trim(),
            self.dynamic_features.trim()
        )
        .trim()
        .to_string()
    }

    fn needs_portrait(&self) -> bool {
        self.needs_identity_assets.unwrap_or(true)
            && self.is_visible.unwrap_or(true)
    }
}

#[must_use]
pub fn source_text(record: &SessionRecord) -> String {
    match record.workflow {
        WorkflowKind::Script2Video => record.script.clone(),
        WorkflowKind::Novel2Video => record.novel_text.clone(),
        WorkflowKind::Idea2Video => record.idea.clone(),
    }
}

pub fn compress_novel(
    chat: &dyn crate::backends::VimaxChat,
    record: &SessionRecord,
) -> VimaxResult<String> {
    let source = source_text(record);
    if source.trim().is_empty() {
        return Err(VimaxError::InvalidParams("empty brief".into()));
    }
    if record.workflow != WorkflowKind::Novel2Video {
        return Ok(source);
    }
    let chunks = novel_chunks(&source, 6000);
    let mut compressed = Vec::new();
    for chunk in chunks {
        let user = NOVEL_USER
            .replace("{novel_chunk}", &chunk)
            .replace("{chunk}", &chunk)
            .replace("{novel}", &chunk);
        compressed.push(chat.complete_text(NOVEL_SYSTEM, &user)?);
    }
    Ok(compressed.join("\n\n"))
}

pub fn novel_chunks(source: &str, max_chars: usize) -> Vec<String> {
    novel_chunks_overlap(source, max_chars, 0)
}

/// 1.7.7 `NovelCompressor` splits at 4000 characters with 400 overlap.
#[must_use]
pub fn novel_chunks_overlap(
    source: &str,
    max_chars: usize,
    overlap: usize,
) -> Vec<String> {
    let trimmed = source.trim();
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= max_chars {
        return vec![trimmed.to_string()];
    }
    let mut chunks = Vec::new();
    let mut start = 0_usize;
    while start < chars.len() {
        let end = (start + max_chars).min(chars.len());
        chunks.push(chars[start..end].iter().collect());
        if end == chars.len() {
            break;
        }
        let step = max_chars.saturating_sub(overlap).max(1);
        start = start.saturating_add(step);
    }
    chunks
}

pub fn develop_drama_engine(
    chat: &dyn crate::backends::VimaxChat,
    idea: &str,
    user_requirement: &str,
) -> VimaxResult<String> {
    let user = DRAMA_USER
        .replace("{idea}", idea)
        .replace("{user_requirement}", user_requirement);
    let raw = chat.complete_text(DRAMA_SYSTEM, &user)?;
    if let Some(engine) = validated_engine(&raw) {
        return serde_json::to_string_pretty(&engine).map_err(Into::into);
    }
    let issues = crate::drama::parse_drama_engine(&raw).map_or_else(
        || "无法解析戏剧引擎 JSON".into(),
        |engine| crate::drama::lint_drama_engine(&engine).join("；"),
    );
    let repair = format!(
        "{user}\n\n上次输出未通过戏剧引擎校验：{issues}\n请返回完整 JSON，必须包含 protagonist、want、obstacle、stakes、status_start、status_end、reversal，以及 4 到 8 条 beats。第一拍必须是 hook，且必须包含 turn 与 payoff。status_end 必须不同于 status_start。action 必须是可拍行为。"
    );
    let repaired = chat.complete_text(DRAMA_SYSTEM, &repair)?;
    if let Some(engine) = validated_engine(&repaired) {
        return serde_json::to_string_pretty(&engine).map_err(Into::into);
    }
    Err(VimaxError::InvalidParams(
        "drama engine failed lint after one repair round".into(),
    ))
}

fn validated_engine(raw: &str) -> Option<crate::drama::DramaEngine> {
    let engine = crate::drama::parse_drama_engine(raw)?;
    if crate::drama::lint_drama_engine(&engine).is_empty() {
        Some(engine)
    } else {
        None
    }
}

/// One show-don't-tell polish round. Residual lint stays as warnings.
#[must_use]
pub fn polish_scenes(
    chat: &dyn crate::backends::VimaxChat,
    scenes: Vec<String>,
) -> Vec<String> {
    let issues = crate::drama::lint_scenes(&scenes);
    if issues.is_empty() {
        return scenes;
    }
    let scenes_json =
        serde_json::to_string_pretty(&scenes).unwrap_or_else(|_| "[]".into());
    let system = POLISH_SYSTEM.replace(
        "{format_instructions}",
        "Return JSON {\"scenes\":[\"...\"]} with the same scene count.",
    );
    let user = POLISH_USER
        .replace("{scenes_json}", &scenes_json)
        .replace("{lint_feedback}", &issues.join("\n"));
    let Ok(raw) = chat.complete_text(&system, &user) else {
        return scenes;
    };
    let polished = parse_scenes(&raw);
    if polished.len() == scenes.len() {
        polished
    } else {
        scenes
    }
}

/// Hard max scenes for a film-level budget (for post-LLM fold).
#[must_use]
pub fn max_scenes_for_budget(total_secs: u32) -> usize {
    let clips = total_secs.div_ceil(CLIP_MAX_SECS).max(1);
    usize::try_from(clips).unwrap_or(1).clamp(1, 8)
}

/// Keep overflow scene text by concatenating the tail into the last kept scene.
#[must_use]
pub fn fold_scenes_to_budget(
    mut scenes: Vec<String>,
    max_scenes: usize,
) -> Vec<String> {
    let max_scenes = max_scenes.max(1);
    if scenes.len() <= max_scenes {
        return scenes;
    }
    let overflow = scenes.split_off(max_scenes.saturating_sub(1));
    if overflow.is_empty() {
        return scenes;
    }
    scenes.push(overflow.join("\n\n"));
    scenes
}

fn scene_texts(list: &[serde_json::Value]) -> Vec<String> {
    list.iter()
        .filter_map(|item| {
            item.as_str().map(ToOwned::to_owned).or_else(|| {
                item.get("script")
                    .or_else(|| item.get("text"))
                    .or_else(|| item.get("content"))
                    .and_then(|field| field.as_str())
                    .map(ToOwned::to_owned)
            })
        })
        .map(|scene| scene.trim().to_string())
        .filter(|scene| !scene.is_empty())
        .collect()
}

pub fn develop_story(
    chat: &dyn crate::backends::VimaxChat,
    idea: &str,
    user_requirement: &str,
) -> VimaxResult<String> {
    let system = SCREENWRITER_SYSTEM
        .replace("{clip_max_secs}", &CLIP_MAX_SECS.to_string());
    let user = SCREENWRITER_USER
        .replace("{idea}", idea)
        .replace("{user_requirement}", user_requirement);
    chat.complete_text(&system, &user)
}

pub fn write_script(
    chat: &dyn crate::backends::VimaxChat,
    story: &str,
    user_requirement: &str,
) -> VimaxResult<String> {
    let script_system = SCRIPT_SYSTEM
        .replace("{clip_max_secs}", &CLIP_MAX_SECS.to_string())
        .replace("{silent_action_secs}", "2")
        .replace("{silent_pack_cap_secs}", "4");
    let script_user = SCRIPT_USER
        .replace("{story}", story)
        .replace("{user_requirement}", user_requirement);
    chat.complete_text(&script_system, &script_user)
}

pub fn extract_characters(
    chat: &dyn crate::backends::VimaxChat,
    script: &str,
    style: &str,
) -> VimaxResult<String> {
    let system = CHARACTER_SYSTEM
        .replace(
            "{format_instructions}",
            "Return JSON: {\"characters\":[{\"identifier_in_scene\":\"\",\"name\":\"\",\"description\":\"\"}]}",
        )
        .replace("{style}", style);
    let user = CHARACTER_USER
        .replace("{script}", script)
        .replace("{style}", style);
    chat.complete_text(&system, &user)
}

pub fn generate_voice_profiles(
    chat: &dyn crate::backends::VimaxChat,
    script: &str,
    style: &str,
    characters: &str,
) -> VimaxResult<String> {
    let user = VOICE_USER
        .replace("{script}", script)
        .replace("{style}", style)
        .replace("{characters_str}", characters);
    chat.complete_text(VOICE_SYSTEM, &user)
}

/// Merge typed voice profiles onto the character bible. Never replace the
/// bible with the raw LLM body.
#[must_use]
pub fn merge_voice_profiles(characters: &str, voiced: &str) -> String {
    let mut roster = parse_character_values(characters);
    if roster.is_empty() {
        return characters.to_string();
    }
    let voices = parse_voice_items(voiced);
    if voices.is_empty() {
        return characters.to_string();
    }
    for (index, character) in roster.iter_mut().enumerate() {
        let Some(object) = character.as_object_mut() else {
            continue;
        };
        let idx = object
            .get("idx")
            .and_then(serde_json::Value::as_i64)
            .unwrap_or_else(|| i64::try_from(index).unwrap_or(0));
        let ident = object
            .get("identifier_in_scene")
            .or_else(|| object.get("name"))
            .and_then(serde_json::Value::as_str)
            .unwrap_or("")
            .to_string();
        if let Some(profile) =
            voices.iter().find_map(|(voice_idx, name, value)| {
                if *voice_idx == idx
                    || (!name.is_empty() && name.eq_ignore_ascii_case(&ident))
                {
                    Some(value.clone())
                } else {
                    None
                }
            })
        {
            object.insert("voice_profile".into(), profile);
        }
    }
    serde_json::json!({ "characters": roster }).to_string()
}

#[must_use]
pub fn clip_bounds_for_model(model: &str) -> (u32, u32) {
    let key = model.to_ascii_lowercase();
    if key.contains("wan") {
        (2, 30)
    } else if key.contains("minimax") || key.contains("h3") {
        (4, 15)
    } else if key.contains("seedance") {
        (5, 15)
    } else {
        (4, 15)
    }
}

#[must_use]
pub fn language_lock(source: &str) -> &'static str {
    if source
        .chars()
        .any(|ch| ('\u{4E00}'..='\u{9FFF}').contains(&ch))
    {
        "Write dialogue, titles, and on-screen text in Chinese, matching the brief."
    } else {
        "Write dialogue, titles, and on-screen text in the same language as the brief."
    }
}

pub fn extract_world_assets(
    chat: &dyn crate::backends::VimaxChat,
    script: &str,
    style: &str,
) -> VimaxResult<String> {
    let user = WORLD_USER
        .replace("{style}", style)
        .replace("{locations}", "")
        .replace("{text}", script);
    chat.complete_text(WORLD_SYSTEM, &user)
}

pub fn generate_portraits(
    image: &dyn crate::backends::VimaxImage,
    working: &std::path::Path,
    characters: &str,
    style: &str,
) -> VimaxResult<Vec<std::path::PathBuf>> {
    let dir = working.join("character_portraits");
    flowy_core::fs::create_dir_all(&dir)?;
    let mut paths = Vec::new();
    for (index, character) in
        parse_characters(characters).into_iter().enumerate()
    {
        if !character.needs_portrait() {
            continue;
        }
        let identifier = if character.identifier_in_scene.trim().is_empty() {
            if character.name.trim().is_empty() {
                format!(
                    "character-{}",
                    character.idx.max(i32::try_from(index + 1).unwrap_or(1))
                )
            } else {
                character.name.clone()
            }
        } else {
            character.identifier_in_scene.clone()
        };
        let prompt = PORTRAIT_PROMPT
            .replace("{identifier}", &identifier)
            .replace("{features}", &character.features())
            .replace("{style}", &production_look_lock(style));
        let path =
            dir.join(format!("{}_three_view.jpg", safe_name(&identifier)));
        if !crate::media::is_usable_image(&path) {
            generate_image_safe(image, &prompt, &path)?;
        }
        paths.push(path);
        let cameo = dir.join(format!("{}.jpg", safe_name(&identifier)));
        if crate::media::is_usable_image(&cameo) {
            paths.push(cameo);
        }
        let cameo_plate =
            dir.join(format!("{}_cameo.jpg", safe_name(&identifier)));
        if crate::media::is_usable_image(&cameo_plate) {
            paths.push(cameo_plate);
        }
    }
    if paths.is_empty() {
        let path = dir.join("character-1_three_view.jpg");
        if !crate::media::is_usable_image(&path) {
            generate_image_safe(
                image,
                &PORTRAIT_PROMPT
                    .replace("{identifier}", "Lead")
                    .replace("{features}", characters)
                    .replace("{style}", &production_look_lock(style)),
                &path,
            )?;
        }
        paths.push(path);
    }
    Ok(paths)
}

pub fn generate_world_plates(
    image: &dyn crate::backends::VimaxImage,
    working: &std::path::Path,
    world: &str,
    style: &str,
    aspect: &str,
) -> VimaxResult<Vec<std::path::PathBuf>> {
    let dir = working.join("world_assets");
    flowy_core::fs::create_dir_all(&dir)?;
    let props_dir = dir.join("props");
    flowy_core::fs::create_dir_all(&props_dir)?;
    let mut paths = Vec::new();
    let (envs, props) = parse_world_groups(world);
    let look = production_look_lock(style);
    let frame = if aspect.trim().is_empty() {
        "16:9"
    } else {
        aspect
    };
    for (index, plate) in envs.into_iter().enumerate() {
        let prompt = ENV_PLATE_PROMPT
            .replace("{frame}", frame)
            .replace("{theme}", &look)
            .replace("{slugline}", &plate)
            .replace("{description}", &plate)
            .replace("{style}", &look);
        let path = dir.join(format!("plate-{index}.jpg"));
        if !crate::media::is_usable_image(&path) {
            generate_image_safe(image, &prompt, &path)?;
        }
        paths.push(path);
    }
    for (index, prop) in props.into_iter().enumerate() {
        let prompt = format!(
            "White studio product plate of {prop}. Isolated object, no people, no text, {look}."
        );
        let path = props_dir.join(format!("prop-{index}.jpg"));
        if !crate::media::is_usable_image(&path) {
            generate_image_safe(image, &prompt, &path)?;
        }
        paths.push(path);
    }
    if paths.is_empty() {
        let path = dir.join("plate-0.jpg");
        let look = production_look_lock(style);
        let frame = if aspect.trim().is_empty() {
            "16:9"
        } else {
            aspect
        };
        let prompt = ENV_PLATE_PROMPT
            .replace("{frame}", frame)
            .replace("{theme}", &look)
            .replace("{slugline}", world)
            .replace("{description}", world)
            .replace("{style}", &look);
        if !crate::media::is_usable_image(&path) {
            generate_image_safe(image, &prompt, &path)?;
        }
        paths.push(path);
    }
    Ok(paths)
}

fn generate_image_safe(
    image: &dyn crate::backends::VimaxImage,
    prompt: &str,
    path: &std::path::Path,
) -> VimaxResult<()> {
    if image.generate(prompt, &[], path).is_ok()
        && crate::media::is_usable_image(path)
    {
        return Ok(());
    }
    let strict = crate::prompt_safety::sanitize_image_prompt_strict(prompt);
    image.generate(&strict, &[], path)?;
    if crate::media::is_usable_image(path) {
        Ok(())
    } else {
        Err(VimaxError::msg("image generate wrote an unusable file"))
    }
}

pub fn parse_characters(raw: &str) -> Vec<CharacterDraft> {
    parse_character_values(raw)
        .into_iter()
        .filter_map(|item| serde_json::from_value::<CharacterDraft>(item).ok())
        .collect()
}

fn parse_character_values(raw: &str) -> Vec<serde_json::Value> {
    if let Some(json) = extract_json_object(raw)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
        && let Some(list) =
            value.get("characters").and_then(|item| item.as_array())
    {
        return list.clone();
    }
    Vec::new()
}

fn parse_voice_items(raw: &str) -> Vec<(i64, String, serde_json::Value)> {
    let Some(json) = extract_json_object(raw) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let list = value
        .get("voices")
        .or_else(|| value.get("characters"))
        .and_then(|item| item.as_array());
    let Some(list) = list else {
        return Vec::new();
    };
    list.iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let profile = item
                .get("voice_profile")
                .cloned()
                .or_else(|| item.get("voiceProfile").cloned())?;
            if profile.is_null() {
                return None;
            }
            let idx = item
                .get("idx")
                .and_then(serde_json::Value::as_i64)
                .unwrap_or_else(|| i64::try_from(index).unwrap_or(0));
            let name = item
                .get("identifier_in_scene")
                .or_else(|| item.get("name"))
                .and_then(serde_json::Value::as_str)
                .unwrap_or("")
                .to_string();
            Some((idx, name, profile))
        })
        .collect()
}

fn parse_world_groups(raw: &str) -> (Vec<String>, Vec<String>) {
    let mut envs = Vec::new();
    let mut props = Vec::new();
    if let Some(json) = extract_json_object(raw)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
    {
        for key in ["environments", "locations", "plates"] {
            envs.extend(world_texts(value.get(key)));
        }
        props.extend(world_texts(value.get("props")));
    }
    envs.retain(|item| !item.trim().is_empty());
    props.retain(|item| !item.trim().is_empty());
    envs.truncate(6);
    props.truncate(4);
    (envs, props)
}

fn world_texts(value: Option<&serde_json::Value>) -> Vec<String> {
    value
        .and_then(|item| item.as_array())
        .into_iter()
        .flatten()
        .filter_map(|item| {
            item.as_str().map(ToOwned::to_owned).or_else(|| {
                item.get("description")
                    .or_else(|| item.get("name"))
                    .and_then(|desc| desc.as_str())
                    .map(ToOwned::to_owned)
            })
        })
        .collect()
}

fn safe_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    if cleaned.trim_matches('-').is_empty() {
        "character".into()
    } else {
        cleaned
    }
}

pub fn design_storyboard(
    chat: &dyn crate::backends::VimaxChat,
    record: &SessionRecord,
    script: &str,
    characters: &str,
) -> VimaxResult<Vec<ShotPacket>> {
    let system = STORYBOARD_SYSTEM
        .replace("{format_instructions}", "Return a JSON array of shots with idx, title, visual_desc, audio_desc, duration_secs.")
        .replace("{clip_duration_rules}", "Keep each shot inside the selected video model clip window.")
        .replace("{speech_budget}", "");
    let user = STORYBOARD_USER
        .replace("{script_str}", script)
        .replace("{characters_str}", characters)
        .replace("{user_requirement_str}", &record.user_requirement);
    let raw = chat.complete_text(&system, &user)?;
    parse_storyboard(&raw)
}

pub fn parse_storyboard(raw: &str) -> VimaxResult<Vec<ShotPacket>> {
    let json = extract_json_array(raw).unwrap_or(raw);
    let drafts: Vec<ShotDraft> = serde_json::from_str(json).map_err(|_| {
        VimaxError::InvalidParams("storyboard JSON missing".into())
    })?;
    if drafts.is_empty() {
        return Err(VimaxError::InvalidParams("empty storyboard".into()));
    }
    Ok(drafts
        .into_iter()
        .enumerate()
        .map(|(index, draft)| {
            let idx = if draft.idx > 0 {
                draft.idx
            } else {
                i32::try_from(index + 1).unwrap_or(1)
            };
            let mut packet = ShotPacket::new(
                idx,
                if draft.title.trim().is_empty() {
                    format!("Shot {idx}")
                } else {
                    draft.title
                },
                if draft.visual_desc.trim().is_empty() {
                    draft.audio_desc.clone()
                } else {
                    draft.visual_desc
                },
            );
            if !draft.audio_desc.trim().is_empty() {
                packet.audio_desc = draft.audio_desc;
            }
            if let Some(duration) = draft.duration_secs {
                packet.duration_secs = duration;
            }
            packet.cam_idx = draft.cam_idx;
            packet
        })
        .collect())
}

#[must_use]
pub fn character_summary(raw: &str) -> String {
    if let Some(json) = extract_json_object(raw)
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(json)
        && let Some(list) =
            value.get("characters").and_then(|item| item.as_array())
    {
        return list
            .iter()
            .filter_map(|item| {
                serde_json::from_value::<CharacterDraft>(item.clone()).ok()
            })
            .map(|character| {
                let name = if character.identifier_in_scene.trim().is_empty() {
                    character.name
                } else {
                    character.identifier_in_scene
                };
                format!("{name}: {}", character.description)
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    raw.to_string()
}

fn scene_heading(heading: &str) -> bool {
    heading.starts_with("INT.")
        || heading.starts_with("EXT.")
        || heading.starts_with("INT ")
        || heading.starts_with("EXT ")
        || heading.starts_with("内景")
        || heading.starts_with("外景")
        || episode_heading(heading)
        || scene_code_heading(heading)
        || (heading.starts_with('第') && heading.contains('场'))
}

fn episode_heading(heading: &str) -> bool {
    let Some(rest) = heading.strip_prefix('第') else {
        return false;
    };
    let trimmed = rest.trim_start();
    let digits = trimmed.chars().take_while(char::is_ascii_digit).count();
    digits > 0
        && trimmed
            .chars()
            .skip(digits)
            .collect::<String>()
            .trim_start()
            .starts_with('集')
}

fn scene_code_heading(heading: &str) -> bool {
    let mut chars = heading.chars();
    let mut saw_digit = false;
    while let Some(ch) = chars.next() {
        if ch.is_ascii_digit() {
            saw_digit = true;
            continue;
        }
        if ch.is_whitespace() {
            continue;
        }
        if saw_digit && matches!(ch, '-' | '–' | '—') {
            return chars
                .find(|item| !item.is_whitespace())
                .is_some_and(|item| item.is_ascii_digit());
        }
        return false;
    }
    false
}

/// True when the user asked for anime / animation / illustration.
#[must_use]
pub fn wants_stylized_non_photoreal(user_style: &str) -> bool {
    let raw = user_style.trim();
    if raw.is_empty() {
        return false;
    }
    let lower_raw = raw.to_ascii_lowercase();
    const EN: &[&str] = &[
        "anime",
        "animation",
        "animated",
        "cartoon",
        "toon",
        "manga",
        "manhwa",
        "webtoon",
        "donghua",
        "comic",
        "illustration",
        "illustrated",
        "storybook",
        "watercolor",
        "claymation",
        "pixel-art",
        "pixel art",
        "ghibli",
        "pixar",
    ];
    if EN
        .iter()
        .any(|needle| positive_style_needle(&lower_raw, needle))
    {
        return true;
    }
    const ZH: &[&str] = &[
        "动画",
        "动漫",
        "二次元",
        "国漫",
        "卡通",
        "漫画",
        "插画",
        "手绘",
        "水彩",
        "水墨",
        "油画",
        "绘本",
        "黏土",
        "定格",
        "像素",
    ];
    ZH.iter()
        .any(|needle| positive_style_needle_zh(raw, needle))
}

/// Compact Style noun-phrase shared by bible images.
#[must_use]
pub fn production_look_lock(user_style: &str) -> String {
    resolve_visual_style(user_style)
}

/// Heuristic: child / kid / 小孩 / age cues in id or features.
#[must_use]
pub fn looks_like_child_character(identifier: &str, features: &str) -> bool {
    let blob = format!("{identifier} {features}");
    if let Some(age) = parse_character_age_years(&blob) {
        return age < 18;
    }
    const CJK_NEEDLES: &[&str] = &[
        "小孩",
        "儿童",
        "孩子",
        "男童",
        "女童",
        "男孩",
        "女孩",
        "幼儿",
        "少年",
        "少女",
        "小学生",
    ];
    if CJK_NEEDLES.iter().any(|needle| blob.contains(needle)) {
        return true;
    }
    let lower = blob.to_ascii_lowercase();
    const EN_WORDS: &[&str] = &[
        "child",
        "kid",
        "kids",
        "boy",
        "girl",
        "toddler",
        "infant",
        "baby",
        "teen",
        "teenager",
        "preteen",
        "schoolgirl",
        "schoolboy",
    ];
    EN_WORDS.iter().any(|word| has_ascii_word(&lower, word))
}

fn parse_character_age_years(text: &str) -> Option<u32> {
    let chars: Vec<char> = text.chars().collect();
    for i in 0..chars.len() {
        if chars[i] != '岁' || i == 0 {
            continue;
        }
        let mut j = i;
        while j > 0 && chars[j - 1].is_whitespace() {
            j -= 1;
        }
        let end = j;
        while j > 0 && chars[j - 1].is_ascii_digit() {
            j -= 1;
        }
        if j < end
            && let Ok(n) =
                chars[j..end].iter().collect::<String>().parse::<u32>()
            && n > 0
            && n < 120
        {
            return Some(n);
        }
    }
    None
}

fn positive_style_needle(lower: &str, needle: &str) -> bool {
    let needle = needle.to_ascii_lowercase();
    let mut start = 0;
    while let Some(rel) = lower.get(start..).and_then(|text| text.find(&needle))
    {
        let abs = start + rel;
        let before = &lower[..abs];
        let clause_start = after_last_clause_delim(before);
        let clause = before.get(clause_start..).unwrap_or("").trim_start();
        let negated = clause.contains("not ")
            || clause.contains("no ")
            || clause.contains("never ")
            || clause.contains("without ")
            || clause.contains("forbid")
            || clause.contains("avoid ")
            || clause.contains("禁止")
            || clause.contains("不要");
        if !negated {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn positive_style_needle_zh(raw: &str, needle: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = raw.get(start..).and_then(|text| text.find(needle)) {
        let abs = start + rel;
        let before = &raw[..abs];
        let clause_start = after_last_clause_delim(before);
        let clause = before.get(clause_start..).unwrap_or("").trim_start();
        let negated = clause.contains('不')
            || clause.contains('非')
            || clause.contains("禁止")
            || clause.contains("避免");
        if !negated {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn after_last_clause_delim(before: &str) -> usize {
    const DELIMS: &[char] = &['。', '；', '！', '？', '.', ';', '!', '?', '\n'];
    let Some(index) = before.rfind(DELIMS) else {
        return 0;
    };
    let ch = before[index..].chars().next().unwrap_or('\n');
    index + ch.len_utf8()
}

fn has_ascii_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let hay = haystack.as_bytes();
    let needle = word.as_bytes();
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if &hay[i..i + needle.len()] == needle {
            let before_ok = i == 0 || !hay[i - 1].is_ascii_alphabetic();
            let after = i + needle.len();
            let after_ok =
                after >= hay.len() || !hay[after].is_ascii_alphabetic();
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn extract_json_array(raw: &str) -> Option<&str> {
    let start = raw.find('[')?;
    let end = raw.rfind(']')?;
    raw.get(start..=end)
}

fn extract_json_object(raw: &str) -> Option<&str> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    raw.get(start..=end)
}
