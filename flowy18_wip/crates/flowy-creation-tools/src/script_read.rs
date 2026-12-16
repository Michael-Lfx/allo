//! Read-only screenplay tools. Their text is sorted so the same file always
//! produces the same tool result.

use std::path::{Path, PathBuf};

use flowy_agent_core::ToolExecutionResult;
use flowy_creation::{
    NamedSetting, PlaceCard, SpeakerCard, SpeechRate, blocks_planning,
    estimate_episode, parse_character, parse_episode, parse_named_setting,
    parse_style, validate_episode,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::policy::relative_inside;
use crate::session::{bound_folder, bound_session_brief, require_session};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PathArgs {
    path: String,
}

pub fn opus_overview(
    catalog_path: &Path,
    session_id: Option<&str>,
) -> ToolExecutionResult {
    let session_id = match require_session(session_id) {
        Ok(session_id) => session_id,
        Err(result) => return *result,
    };
    match bound_session_brief(catalog_path, session_id) {
        Some(brief) => ToolExecutionResult::success_text(
            brief.clone(),
            json!({ "brief": brief }),
        ),
        None => {
            ToolExecutionResult::error("unbound", "this session has no opus")
        }
    }
}

pub fn script_validate(
    catalog_path: &Path,
    session_id: Option<&str>,
    args: &Value,
) -> ToolExecutionResult {
    let (folder, path) = match episode_path(catalog_path, session_id, args) {
        Ok(found) => found,
        Err(result) => return *result,
    };
    let text = match flowy_core::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return ToolExecutionResult::error("read", error.to_string());
        }
    };
    let doc = parse_episode(&text);
    let cast = load_cast(&folder);
    let places = load_places(&folder);
    let rate = load_rate(&folder);
    let mut issues = validate_episode(&doc, &cast, &places, rate);
    issues.sort_by(|left, right| {
        left.code
            .as_str()
            .cmp(right.code.as_str())
            .then(left.detail.cmp(&right.detail))
            .then(left.level.as_str().cmp(right.level.as_str()))
    });
    let mut lines = Vec::with_capacity(issues.len() + 1);
    for issue in &issues {
        lines.push(format!(
            "{}\t{}\t{}",
            issue.level.as_str(),
            issue.code.as_str(),
            issue.detail
        ));
    }
    let planning = if blocks_planning(&issues) {
        "blocked"
    } else {
        "open"
    };
    lines.push(format!("planning\t{planning}"));
    let text = lines.join("\n");
    ToolExecutionResult::success_text(text, json!({ "planning": planning }))
}

pub fn script_outline(
    catalog_path: &Path,
    session_id: Option<&str>,
    args: &Value,
) -> ToolExecutionResult {
    let (_folder, path) = match episode_path(catalog_path, session_id, args) {
        Ok(found) => found,
        Err(result) => return *result,
    };
    let text = match flowy_core::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return ToolExecutionResult::error("read", error.to_string());
        }
    };
    let doc = parse_episode(&text);
    let mut lines = Vec::new();
    for scene in &doc.episode.scenes {
        let anchor = scene.anchor.as_deref().unwrap_or("-");
        lines.push(format!("{anchor}\t{}", scene.title));
    }
    let text = lines.join("\n");
    ToolExecutionResult::success_text(text, json!({ "scenes": lines.len() }))
}

pub fn script_estimate_duration(
    catalog_path: &Path,
    session_id: Option<&str>,
    args: &Value,
) -> ToolExecutionResult {
    let (folder, path) = match episode_path(catalog_path, session_id, args) {
        Ok(found) => found,
        Err(result) => return *result,
    };
    let text = match flowy_core::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            return ToolExecutionResult::error("read", error.to_string());
        }
    };
    let doc = parse_episode(&text);
    let estimate = estimate_episode(&doc.episode, load_rate(&folder));
    let text = format!(
        "speakable_units\t{}\nfast_seconds\t{:.1}\nslow_seconds\t{:.1}\naction_blocks\t{}\naction_timing\t{}",
        estimate.speakable_units,
        estimate.fast_seconds,
        estimate.slow_seconds,
        estimate.action_blocks,
        estimate.action_timing
    );
    ToolExecutionResult::success_text(
        text,
        json!({
            "speakable_units": estimate.speakable_units,
            "action_blocks": estimate.action_blocks
        }),
    )
}

fn episode_path(
    catalog_path: &Path,
    session_id: Option<&str>,
    args: &Value,
) -> Result<(PathBuf, PathBuf), Box<ToolExecutionResult>> {
    let session_id = require_session(session_id)?;
    let args =
        serde_json::from_value::<PathArgs>(args.clone()).map_err(|error| {
            Box::new(ToolExecutionResult::error(
                "invalid_arguments",
                error.to_string(),
            ))
        })?;
    let folder = bound_folder(catalog_path, session_id)?;
    let path = relative_inside(&folder, &args.path).ok_or_else(|| {
        Box::new(ToolExecutionResult::error(
            "invalid_path",
            "the episode path escaped the opus folder",
        ))
    })?;
    Ok((folder, path))
}

fn load_cast(folder: &Path) -> Vec<SpeakerCard> {
    markdown_files(&folder.join("设定集").join("角色"))
        .into_iter()
        .filter_map(|path| flowy_core::fs::read_to_string(&path).ok())
        .map(|text| parse_character(&text))
        .filter(|card| card.front_error.is_none())
        .map(|card| SpeakerCard {
            id: card.id,
            name: card.name,
            aliases: card.aliases,
        })
        .collect()
}

fn load_places(folder: &Path) -> Vec<PlaceCard> {
    markdown_files(&folder.join("设定集").join("地点"))
        .into_iter()
        .filter_map(|path| flowy_core::fs::read_to_string(&path).ok())
        .map(|text| parse_named_setting(&text))
        .filter(|card| card.front_error.is_none())
        .map(place_card)
        .collect()
}

fn place_card(card: NamedSetting) -> PlaceCard {
    PlaceCard {
        id: card.id,
        name: card.name,
        aliases: card.aliases,
    }
}

fn load_rate(folder: &Path) -> SpeechRate {
    let path = folder.join("设定集").join("风格.md");
    flowy_core::fs::read_to_string(&path).map_or_else(
        |_| SpeechRate::standard(),
        |text| {
            let style = parse_style(&text);
            if style.front_error.is_some() {
                SpeechRate::standard()
            } else {
                style.speech_rate
            }
        },
    )
}

fn markdown_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut listed: Vec<_> = entries.flatten().collect();
    listed.sort_by_key(flowy_core::fs::DirEntry::file_name);
    listed
        .into_iter()
        .filter(|entry| {
            entry.file_type().is_ok_and(|kind| kind.is_file())
                && entry.path().extension().is_some_and(|extension| {
                    extension
                        .to_str()
                        .is_some_and(|text| text.eq_ignore_ascii_case("md"))
                })
        })
        .map(|entry| entry.path())
        .collect()
}
