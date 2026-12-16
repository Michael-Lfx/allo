//! Character, place, prop, and style cards.
//!
//! Places and props share one card shape. Characters add the four fixed
//! sections the continuity notes read from.

use crate::duration::{SpeechRate, speech_rate_from_front};
use crate::front_matter::{FrontMatter, FrontValue};
use crate::text_shape::OwnedText;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CharacterSetting {
    pub source: String,
    pub id: Option<String>,
    pub name: String,
    pub aliases: Vec<String>,
    pub role: Option<String>,
    pub voice: Option<String>,
    pub references: Vec<String>,
    pub appearance: String,
    pub personality: String,
    pub background: String,
    pub current_state: String,
    pub front_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedSetting {
    pub source: String,
    pub id: Option<String>,
    pub name: String,
    pub aliases: Vec<String>,
    pub references: Vec<String>,
    pub description: String,
    pub front_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StyleSetting {
    pub source: String,
    pub aspect_ratio: Option<String>,
    pub resolution: Option<String>,
    pub output_language: Option<String>,
    pub visual_style: Option<String>,
    pub speech_rate: SpeechRate,
    pub front_error: Option<String>,
}

#[must_use]
pub fn parse_character(source: &str) -> CharacterSetting {
    let text = OwnedText::parse(source);
    let front = text.front_matter();
    let body = text.body_lines();
    CharacterSetting {
        source: source.to_string(),
        id: front.and_then(FrontMatter::id).map(str::to_string),
        name: scalar(front, "name"),
        aliases: string_list(front, "aliases"),
        role: optional_scalar(front, "role"),
        voice: optional_scalar(front, "voice"),
        references: string_list(front, "references"),
        appearance: section_text(body, "外貌"),
        personality: section_text(body, "性格"),
        background: section_text(body, "背景"),
        current_state: section_text(body, "当前状态"),
        front_error: text.front_error().map(str::to_string),
    }
}

#[must_use]
pub fn parse_named_setting(source: &str) -> NamedSetting {
    let text = OwnedText::parse(source);
    let front = text.front_matter();
    NamedSetting {
        source: source.to_string(),
        id: front.and_then(FrontMatter::id).map(str::to_string),
        name: scalar(front, "name"),
        aliases: string_list(front, "aliases"),
        references: string_list(front, "references"),
        description: trimmed_body(text.body_lines()),
        front_error: text.front_error().map(str::to_string),
    }
}

#[must_use]
pub fn parse_style(source: &str) -> StyleSetting {
    let text = OwnedText::parse(source);
    let front = text.front_matter();
    let speech_rate =
        front.map_or_else(SpeechRate::standard, speech_rate_from_front);
    StyleSetting {
        source: source.to_string(),
        aspect_ratio: optional_scalar(front, "aspect_ratio"),
        resolution: optional_scalar(front, "resolution"),
        output_language: optional_scalar(front, "output_language"),
        visual_style: optional_scalar(front, "visual_style"),
        speech_rate,
        front_error: text.front_error().map(str::to_string),
    }
}

fn scalar(front: Option<&FrontMatter>, key: &str) -> String {
    optional_scalar(front, key).unwrap_or_default()
}

fn optional_scalar(front: Option<&FrontMatter>, key: &str) -> Option<String> {
    let text = front.and_then(|matter| matter.scalar(key))?;
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

fn string_list(front: Option<&FrontMatter>, key: &str) -> Vec<String> {
    let Some(front) = front else {
        return Vec::new();
    };
    match front.get(key) {
        Some(FrontValue::List(items)) => items.clone(),
        Some(FrontValue::Scalar(text)) if !text.is_empty() => {
            vec![text.clone()]
        }
        _ => Vec::new(),
    }
}

fn section_text(lines: &[String], heading: &str) -> String {
    let mut collecting = false;
    let mut kept = Vec::new();
    for line in lines {
        if let Some(title) = line.strip_prefix("## ") {
            collecting = title.trim() == heading;
            continue;
        }
        if collecting {
            kept.push(line.clone());
        }
    }
    trim_empty_edges(&mut kept);
    kept.join("\n")
}

fn trimmed_body(lines: &[String]) -> String {
    let mut kept = lines.to_vec();
    trim_empty_edges(&mut kept);
    kept.join("\n")
}

fn trim_empty_edges(lines: &mut Vec<String>) {
    while lines.first().is_some_and(String::is_empty) {
        lines.remove(0);
    }
    while lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }
}
