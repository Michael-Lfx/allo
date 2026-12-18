//! Setting cards the creation desk can show before it generates images.
//!
//! The markdown files under `设定集/` stay the source of truth. This read
//! does not write them.

use std::path::Path;

use crate::bible::{parse_character, parse_named_setting};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKind {
    Character,
    Place,
    Prop,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingCard {
    pub kind: SettingKind,
    pub name: String,
    pub detail: String,
}

#[must_use]
pub fn setting_cards(folder: &Path) -> Vec<SettingCard> {
    let root = folder.join("设定集");
    let mut cards = Vec::new();
    push_characters(&root.join("角色"), &mut cards);
    push_named(SettingKind::Place, &root.join("地点"), &mut cards);
    push_named(SettingKind::Prop, &root.join("道具"), &mut cards);
    cards
}

fn push_characters(dir: &Path, cards: &mut Vec<SettingCard>) {
    for path in markdown_in(dir) {
        let Ok(bytes) = flowy_core::fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let card = parse_character(&text);
        let name = if card.name.trim().is_empty() {
            file_title(&path)
        } else {
            card.name
        };
        if name.is_empty() {
            continue;
        }
        cards.push(SettingCard {
            kind: SettingKind::Character,
            name,
            detail: card.appearance,
        });
    }
}

fn push_named(kind: SettingKind, dir: &Path, cards: &mut Vec<SettingCard>) {
    for path in markdown_in(dir) {
        let Ok(bytes) = flowy_core::fs::read(&path) else {
            continue;
        };
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let card = parse_named_setting(&text);
        let name = if card.name.trim().is_empty() {
            file_title(&path)
        } else {
            card.name
        };
        if name.is_empty() {
            continue;
        }
        cards.push(SettingCard {
            kind,
            name,
            detail: card.description,
        });
    }
}

fn markdown_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = flowy_core::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("md") {
            paths.push(path);
        }
    }
    paths.sort();
    paths
}

fn file_title(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("")
        .trim()
        .to_string()
}
